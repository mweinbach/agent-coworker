//! Edits inside a paragraph: typing, deleting, formatting, links, splitting, and joining.
//!
//! Offsets are byte offsets into [`Para::text`]. With change tracking on, removed text is marked
//! instead of taken out, so it keeps its place in the file but not in the paragraph's text.

use crate::docs::content::{COLUMN_BREAK, PAGE_BREAK, Para, Piece, PieceKind};
use crate::docs::styles::StyleKind;
use crate::docs::xml::{NodeId, Xml, escape};
use crate::render::text::OBJECT_CHAR;

use super::format::{self, PARA, RUN};
use super::spec::{Run, TextFormat};
use super::{At, Editor};

/// Text that an edit of the words around it keeps.
pub fn is_kept(c: char) -> bool {
    matches!(c, OBJECT_CHAR | PAGE_BREAK | COLUMN_BREAK)
}

/// The runs of a paragraph in order, without those in text boxes.
pub(super) fn runs_of(xml: &Xml, para: NodeId) -> Vec<NodeId> {
    let mut out = Vec::new();
    let mut stack = vec![para];
    while let Some(node) = stack.pop() {
        if xml.is(node, "r") {
            out.push(node);
        } else {
            stack.extend(xml.elements(node).rev());
        }
    }
    out
}

/// The runs of each complex field that starts and ends in the paragraph.
fn field_spans(xml: &Xml, para: NodeId) -> Vec<Vec<NodeId>> {
    let runs = runs_of(xml, para);
    let mut open = Vec::new();
    let mut out = Vec::new();
    for (index, run) in runs.iter().enumerate() {
        for mark in xml.all(*run, "fldChar") {
            match xml.attr(mark, "fldCharType").as_deref() {
                Some("begin") => open.push(index),
                Some("end") => {
                    if let Some(start) = open.pop() {
                        out.push(runs[start..=index].to_vec());
                    }
                }
                _ => {}
            }
        }
    }
    out
}

fn run_is_empty(xml: &Xml, run: NodeId) -> bool {
    xml.elements(run)
        .all(|n| matches!(xml.tag(n), "rPr" | "lastRenderedPageBreak"))
}

/// Takes out wrappers that hold nothing after an edit.
pub(super) fn prune(xml: &mut Xml, para: NodeId, mut node: Option<NodeId>) {
    while let Some(id) = node {
        if id == para {
            return;
        }
        let parent = xml.parent(id);
        let gone = match xml.tag(id) {
            "r" => run_is_empty(xml, id),
            "hyperlink" | "ins" | "del" | "moveTo" | "moveFrom" | "fldSimple" | "smartTag"
            | "mc:Choice" | "mc:Fallback" => xml.elements(id).next().is_none(),
            // The branch that is shown went, and the others are the same thing for other apps.
            "mc:AlternateContent" => true,
            _ => false,
        };
        if !gone {
            return;
        }
        xml.detach(id);
        node = parent;
    }
}

/// Splits a run so that `child` starts a new one after it.
fn split_run(xml: &mut Xml, run: NodeId, child: NodeId) -> Result<NodeId, String> {
    let new = xml.clone_shallow(run)?;
    if let Some(props) = xml.child(run, "rPr") {
        let props = xml.clone_subtree(props)?;
        xml.append(new, props);
    }
    let mut child = child;
    while let Some(parent) = xml.parent(child).filter(|p| *p != run) {
        child = parent;
    }
    let from = xml.index_in_parent(child);
    for node in xml.children_from(run, from) {
        xml.append(new, node);
    }
    xml.insert_after(run, new);
    Ok(new)
}

/// Splits a wrapper so that everything after `child` moves into a copy of it.
pub(super) fn split_after(xml: &mut Xml, wrapper: NodeId, child: NodeId) -> Result<(), String> {
    let from = xml.index_in_parent(child) + 1;
    let rest = xml.children_from(wrapper, from);
    if rest.iter().all(|n| xml.tag(*n).is_empty()) {
        return Ok(());
    }
    let copy = xml.clone_shallow(wrapper)?;
    for node in rest {
        xml.append(copy, node);
    }
    xml.insert_after(wrapper, copy);
    Ok(())
}

/// Splits a wrapper so that `child` and what follows it move into a copy, which is returned.
pub(super) fn split_before(
    xml: &mut Xml,
    wrapper: NodeId,
    child: NodeId,
) -> Result<NodeId, String> {
    let from = xml.index_in_parent(child);
    if xml.children(wrapper)[..from]
        .iter()
        .all(|n| xml.tag(*n).is_empty())
    {
        return Ok(wrapper);
    }
    let copy = xml.clone_shallow(wrapper)?;
    for node in xml.children_from(wrapper, from) {
        xml.append(copy, node);
    }
    xml.insert_after(wrapper, copy);
    Ok(copy)
}

/// Replaces characters of a `w:t`, counted in the text as shown.
fn splice(xml: &mut Xml, node: NodeId, from: usize, to: usize, new: &str) {
    let raw = xml.text(node).into_owned();
    let keeps = xml.attr(node, "xml:space").as_deref() == Some("preserve");
    let shown = if keeps { &*raw } else { raw.trim_matches(' ') };
    let text: String = shown
        .chars()
        .take(from)
        .chain(new.chars())
        .chain(shown.chars().skip(to))
        .collect();
    xml.set_text(node, &text);
}

fn chars(text: &str) -> usize {
    text.chars().count()
}

/// The inside of a run for text that can hold tabs and breaks.
pub fn run_content(text: &str) -> String {
    let mut out = String::new();
    let mut plain = String::new();
    let flush = |plain: &mut String, out: &mut String| {
        if !plain.is_empty() {
            out.push_str(&format!(
                r#"<w:t xml:space="preserve">{}</w:t>"#,
                escape(plain)
            ));
            plain.clear();
        }
    };
    for c in text.chars() {
        let item = match c {
            '\n' => "<w:br/>",
            '\t' => "<w:tab/>",
            PAGE_BREAK => r#"<w:br w:type="page"/>"#,
            COLUMN_BREAK => r#"<w:br w:type="column"/>"#,
            '\u{0}'..='\u{1f}' | OBJECT_CHAR | '\u{fffe}' | '\u{ffff}' => continue,
            c => {
                plain.push(c);
                continue;
            }
        };
        flush(&mut plain, &mut out);
        out.push_str(item);
    }
    flush(&mut plain, &mut out);
    out
}

/// Whether text can go into an existing `w:t`.
fn is_plain(text: &str) -> bool {
    text.chars().all(|c| !c.is_control() && c != OBJECT_CHAR)
}

/// Turns the text of a run into deleted text, or back.
pub fn mark_run_text(xml: &mut Xml, run: NodeId, deleted: bool) {
    for node in xml.elements(run).collect::<Vec<_>>() {
        let name = match (xml.tag(node), deleted) {
            ("t", true) => "delText",
            ("instrText", true) => "delInstrText",
            ("delText", false) => "t",
            ("delInstrText", false) => "instrText",
            _ => continue,
        };
        xml.rename(node, name);
    }
}

fn is_text(piece: &Piece) -> bool {
    matches!(
        piece.kind,
        PieceKind::Text | PieceKind::Tab | PieceKind::Break
    )
}

impl Editor {
    /// Makes sure a run ends at `offset`.
    fn boundary(&mut self, at: &At, offset: usize) -> Result<(), String> {
        let para = self.para(at);
        if let Some(piece) = para
            .pieces
            .iter()
            .find(|p| p.start < offset && offset < p.end && p.kind == PieceKind::Text)
        {
            let keep = chars(&para.text[piece.start..offset]);
            let all = chars(&para.text[piece.start..piece.end]);
            let xml = self.docx.xml_mut(&at.part);
            let rest = xml.clone_subtree(piece.node)?;
            splice(xml, piece.node, keep, all, "");
            splice(xml, rest, 0, keep, "");
            xml.insert_after(piece.node, rest);
        }
        let para = self.para(at);
        let next = para
            .pieces
            .iter()
            .position(|p| p.start >= offset && p.start < p.end);
        let Some(next) = next else {
            return Ok(());
        };
        let piece = &para.pieces[next];
        let shares = para.pieces[..next]
            .iter()
            .any(|p| p.run == piece.run && p.start < p.end);
        if shares {
            split_run(self.docx.xml_mut(&at.part), piece.run, piece.node)?;
        }
        Ok(())
    }

    fn is_own_insertion(&self, xml: &Xml, node: NodeId) -> bool {
        self.track
            && matches!(xml.tag(node), "ins" | "moveTo")
            && xml.attr(node, "author").as_deref() == Some(&self.options.author)
    }

    /// `w:ins` or `w:del` with this editor's author and a new id.
    pub(super) fn change_tag(&mut self, tag: &str) -> String {
        self.next_change += 1;
        format!(
            r#"<w:{tag} w:id="{}" w:author="{}" w:date="{}"/>"#,
            self.next_change,
            escape(&self.options.author),
            escape(&self.options.date),
        )
    }

    /// A new run. `base` is the run whose formatting it starts from.
    pub(super) fn new_run(
        &mut self,
        part: &str,
        base: Option<NodeId>,
        unlink: bool,
        run: &Run,
    ) -> Result<NodeId, String> {
        let xml = self.docx.xml_mut(part);
        let node = xml.fragment(&format!("<w:r>{}</w:r>", run_content(&run.text)))?;
        let base = base.and_then(|b| {
            if xml.is(b, "r") {
                xml.child(b, "rPr")
            } else {
                Some(b)
            }
        });
        if let Some(base) = base {
            let props = xml.clone_subtree(base)?;
            for tag in ["ins", "del", "moveFrom", "moveTo", "rPrChange"] {
                xml.remove_all(props, tag);
            }
            xml.rename(props, "rPr");
            xml.insert(node, 0, props);
        }
        if unlink {
            self.plain_link_look(part, node);
        }
        self.format_run(part, node, &run.format, false)?;
        let Some(link) = run.format.link.as_deref().filter(|l| !format::is_none(l)) else {
            return Ok(node);
        };
        let wrapper = self.link_element(part, link)?;
        self.look_like_link(part, node)?;
        let xml = self.docx.xml_mut(part);
        xml.append(wrapper, node);
        Ok(wrapper)
    }

    pub(super) fn link_element(&mut self, part: &str, link: &str) -> Result<NodeId, String> {
        let link = link.trim();
        let attrs = match link.strip_prefix('#') {
            Some(name) => format!(r#"w:anchor="{}""#, escape(name)),
            None => {
                let scheme = link.split_once(':').map(|s| s.0.to_ascii_lowercase());
                match scheme.as_deref() {
                    Some("http" | "https" | "mailto" | "tel") => {}
                    _ => {
                        return Err(format!(
                            "\"{link}\" is not a link. Use an http, https, mailto, or tel address, or #bookmark."
                        ));
                    }
                }
                let id = self.docx.package.relate(part, "hyperlink", link, true)?;
                format!(r#"r:id="{id}""#)
            }
        };
        self.docx
            .xml_mut(part)
            .fragment(&format!(r#"<w:hyperlink {attrs} w:history="1"/>"#))
    }

    fn look_like_link(&mut self, part: &str, run: NodeId) -> Result<(), String> {
        let style = self.style_id("Hyperlink", StyleKind::Character)?;
        let xml = self.docx.xml_mut(part);
        let props = xml.ensure_first(run, "rPr")?;
        format::put(
            xml,
            props,
            &format!(r#"<w:rStyle w:val="{}"/>"#, escape(&style)),
            RUN,
        )
    }

    /// Takes the link look off a run.
    fn plain_link_look(&mut self, part: &str, run: NodeId) {
        let hyperlink = self
            .docx
            .formats
            .styles
            .find("Hyperlink", StyleKind::Character)
            .map(|s| s.id.clone());
        let xml = self.docx.xml_mut(part);
        let Some(props) = xml.child(run, "rPr") else {
            return;
        };
        match xml.child(props, "rStyle") {
            Some(style) if xml.attr(style, "val").as_deref() == hyperlink.as_deref() => {
                xml.detach(style);
            }
            Some(_) => {}
            None => {
                xml.remove_all(props, "u");
                xml.remove_all(props, "color");
            }
        }
    }

    /// Applies formatting to one run, except links.
    fn format_run(
        &mut self,
        part: &str,
        run: NodeId,
        f: &TextFormat,
        tracked: bool,
    ) -> Result<(), String> {
        let wanted = TextFormat {
            link: None,
            ..f.clone()
        };
        if wanted == TextFormat::default() {
            return Ok(());
        }
        let style = match &f.style {
            Some(name) if format::is_none(name) => Some(None),
            Some(name) => Some(Some(self.style_id(name, StyleKind::Character)?)),
            None => None,
        };
        let change = (tracked && self.track).then(|| self.change_tag("rPrChange"));
        let xml = self.docx.xml_mut(part);
        let props = xml.ensure_first(run, "rPr")?;
        let own = xml.ancestors(run).any(|a| {
            xml.is(a, "ins") && xml.attr(a, "author").as_deref() == Some(&self.options.author)
        });
        if let Some(change) = change.filter(|_| !own && xml.child(props, "rPrChange").is_none()) {
            let old = xml.clone_subtree(props)?;
            let change = xml.fragment(&change)?;
            xml.append(change, old);
            xml.append(props, change);
        }
        format::text(xml, props, f)?;
        match style {
            Some(Some(id)) => format::put(
                xml,
                props,
                &format!(r#"<w:rStyle w:val="{}"/>"#, escape(&id)),
                RUN,
            )?,
            Some(None) => xml.remove_all(props, "rStyle"),
            None => {}
        }
        if xml.elements(props).next().is_none() {
            xml.detach(props);
        }
        Ok(())
    }

    /// Puts new runs after `anchor`. `next` is the run that follows; wrappers it is not in, such as
    /// a link that ends here, are left behind unless `stay` is set.
    fn insert_after_run(
        &mut self,
        at: &At,
        anchor: NodeId,
        next: Option<NodeId>,
        base: Option<NodeId>,
        stay: bool,
        runs: &[Run],
    ) -> Result<(), String> {
        let mut anchor = anchor;
        let mut unlink = false;
        let mut own = false;
        loop {
            let xml = self.docx.xml(&at.part);
            let Some(parent) = xml.parent(anchor).filter(|p| *p != at.node) else {
                break;
            };
            if self.is_own_insertion(xml, parent) {
                own = true;
                break;
            }
            let shared = next.is_some_and(|n| xml.ancestors(n).any(|a| a == parent));
            let tag = xml.tag(parent);
            if matches!(tag, "ins" | "moveTo") && self.track {
                split_after(self.docx.xml_mut(&at.part), parent, anchor)?;
            } else if shared || stay || !matches!(tag, "hyperlink" | "fldSimple" | "smartTag") {
                break;
            } else {
                unlink |= tag == "hyperlink";
            }
            anchor = parent;
        }
        for run in runs.iter().filter(|r| !r.text.is_empty()) {
            let mut node = self.new_run(&at.part, base, unlink, run)?;
            if self.track && !own {
                let tag = self.change_tag("ins");
                let xml = self.docx.xml_mut(&at.part);
                let wrapper = xml.fragment(&tag)?;
                xml.append(wrapper, node);
                node = wrapper;
            }
            self.docx.xml_mut(&at.part).insert_after(anchor, node);
            anchor = node;
        }
        Ok(())
    }

    /// Inserts text. It takes on the look of the text before it.
    pub fn insert_runs(&mut self, at: &At, offset: usize, runs: &[Run]) -> Result<(), String> {
        let para = self.para(at);
        let offset = self.check_offset(&para, offset)?;
        let solid = |p: &&Piece| p.start < p.end;
        if let [run] = runs
            && run.format == TextFormat::default()
            && is_plain(&run.text)
            && let Some(piece) = para.pieces.iter().find(|p| {
                p.kind == PieceKind::Text
                    && (p.start < offset || offset == 0)
                    && p.start <= offset
                    && offset <= p.end
                    && p.start < p.end
            })
        {
            let xml = self.docx.xml(&at.part);
            let inside = piece.start < offset && offset < piece.end;
            let open = piece.link.is_none() && piece.field.is_none();
            let own = xml
                .ancestors(piece.run)
                .any(|a| self.is_own_insertion(xml, a));
            if (inside || open) && (!self.track || own) && xml.is(piece.node, "t") {
                let from = chars(&para.text[piece.start..offset]);
                splice(
                    self.docx.xml_mut(&at.part),
                    piece.node,
                    from,
                    from,
                    &run.text,
                );
                return Ok(());
            }
        }
        self.boundary(at, offset)?;
        let para = self.para(at);
        let before = para.pieces.iter().filter(solid).rfind(|p| p.end <= offset);
        let after = para.pieces.iter().filter(solid).find(|p| p.start >= offset);
        let xml = self.docx.xml(&at.part);
        let spans = field_spans(xml, at.node);
        let next = after.map(|p| p.run);
        let text_run = |p: &&Piece| is_text(p);
        let base = para
            .pieces
            .iter()
            .filter(solid)
            .filter(text_run)
            .rfind(|p| p.end <= offset)
            .or_else(|| para.pieces.iter().filter(solid).find(text_run))
            .map(|p| p.run);
        if let Some(before) = before {
            let mut anchor = before.run;
            // Text after a field's result goes after the whole field.
            for span in &spans {
                if span.contains(&before.run)
                    && !next.is_some_and(|n| span.contains(&n))
                    && let Some(last) = span.last()
                {
                    anchor = *last;
                }
            }
            return self.insert_after_run(at, anchor, next, base, false, runs);
        }
        // At the start: put a marker in front of everything and insert after it.
        let mut first = after.map(|p| p.run);
        if let Some(run) = first
            && let Some(span) = spans.iter().find(|s| s.contains(&run))
        {
            first = span.first().copied();
        }
        let unlink = after.is_some_and(|p| p.link.is_some());
        let base = base.or_else(|| xml.path(at.node, &["pPr", "rPr"]));
        let xml = self.docx.xml_mut(&at.part);
        let marker = xml.fragment("<w:r/>")?;
        match first {
            Some(mut node) => {
                while let Some(parent) = xml.parent(node).filter(|p| *p != at.node) {
                    node = parent;
                }
                xml.insert_before(node, marker);
            }
            None => xml.append(at.node, marker),
        }
        // A link's own look does not carry over to text in front of it.
        let base = base.filter(|_| !unlink);
        let result = self.insert_after_run(at, marker, None, base, true, runs);
        self.docx.xml_mut(&at.part).detach(marker);
        result
    }

    fn check_offset(&self, para: &Para, offset: usize) -> Result<usize, String> {
        if offset <= para.text.len() && para.text.is_char_boundary(offset) {
            Ok(offset)
        } else {
            Err(format!(
                "Position {offset} is outside the text of block {}.",
                para.id
            ))
        }
    }

    /// Puts ready-made elements, such as comment marks, at an offset. `leading` keeps them with
    /// the text that follows.
    pub(super) fn insert_nodes(
        &mut self,
        at: &At,
        offset: usize,
        nodes: &[NodeId],
        leading: bool,
    ) -> Result<(), String> {
        self.boundary(at, offset)?;
        let para = self.para(at);
        let solid = |p: &&Piece| p.start < p.end;
        let before = para.pieces.iter().filter(solid).rfind(|p| p.end <= offset);
        let after = para.pieces.iter().filter(solid).find(|p| p.start >= offset);
        let xml = self.docx.xml_mut(&at.part);
        let mut place = match (before, after) {
            (_, Some(after)) if leading || before.is_none() => {
                xml.insert_before(after.run, nodes[0]);
                nodes[0]
            }
            (Some(before), _) => {
                xml.insert_after(before.run, nodes[0]);
                nodes[0]
            }
            _ => {
                let first = usize::from(xml.child(at.node, "pPr").is_some());
                xml.insert(at.node, if leading { first } else { usize::MAX }, nodes[0]);
                nodes[0]
            }
        };
        for node in &nodes[1..] {
            xml.insert_after(place, *node);
            place = *node;
        }
        Ok(())
    }

    /// Removes text, pictures, and note marks between two offsets.
    pub fn delete_range(&mut self, at: &At, start: usize, end: usize) -> Result<(), String> {
        let para = self.para(at);
        let start = self.check_offset(&para, start)?;
        let end = self.check_offset(&para, end)?;
        if start >= end {
            return Ok(());
        }
        if !self.track
            && let Some(piece) = para
                .pieces
                .iter()
                .find(|p| p.kind == PieceKind::Text && p.start <= start && end <= p.end)
            && (piece.start < start || end < piece.end)
            && self.docx.xml(&at.part).is(piece.node, "t")
        {
            let from = chars(&para.text[piece.start..start]);
            let to = chars(&para.text[piece.start..end]);
            splice(self.docx.xml_mut(&at.part), piece.node, from, to, "");
            return Ok(());
        }
        self.boundary(at, start)?;
        self.boundary(at, end)?;
        let para = self.para(at);
        let removed: Vec<&Piece> = para
            .pieces
            .iter()
            .filter(|p| p.start >= start && p.end <= end && p.start < p.end)
            .collect();
        // A field goes away with its last bit of result.
        let mut whole_runs = Vec::new();
        for span in field_spans(self.docx.xml(&at.part), at.node) {
            let mut results = para
                .pieces
                .iter()
                .filter(|p| p.start < p.end && span.contains(&p.run))
                .peekable();
            if results.peek().is_some() && results.all(|p| p.start >= start && p.end <= end) {
                whole_runs.extend(span);
            }
        }
        if self.track {
            let mut runs: Vec<NodeId> = whole_runs;
            for piece in &removed {
                if !runs.contains(&piece.run) {
                    runs.push(piece.run);
                }
            }
            for run in runs {
                self.mark_deleted(at, run)?;
            }
        } else {
            let xml = self.docx.xml_mut(&at.part);
            for run in whole_runs {
                let parent = xml.parent(run);
                xml.detach(run);
                prune(xml, at.node, parent);
            }
            for piece in removed {
                if !xml.attached(piece.node) {
                    continue;
                }
                let parent = xml.parent(piece.node);
                xml.detach(piece.node);
                prune(xml, at.node, parent);
            }
        }
        Ok(())
    }

    /// Marks a run as deleted, or takes it out when it is this author's own insertion.
    pub(super) fn mark_deleted(&mut self, at: &At, run: NodeId) -> Result<(), String> {
        let xml = self.docx.xml(&at.part);
        if xml
            .ancestors(run)
            .any(|a| matches!(xml.tag(a), "del" | "moveFrom"))
        {
            return Ok(());
        }
        if xml.ancestors(run).any(|a| self.is_own_insertion(xml, a)) {
            let xml = self.docx.xml_mut(&at.part);
            let parent = xml.parent(run);
            xml.detach(run);
            prune(xml, at.node, parent);
            return Ok(());
        }
        let index = xml.index_in_parent(run);
        let joined = xml.parent(run).and_then(|p| {
            let before = *xml.children(p).get(index.checked_sub(1)?)?;
            (xml.is(before, "del")
                && xml.attr(before, "author").as_deref() == Some(&self.options.author)
                && xml.attr(before, "date").as_deref() == Some(&self.options.date))
            .then_some(before)
        });
        let tag = joined.is_none().then(|| self.change_tag("del"));
        let xml = self.docx.xml_mut(&at.part);
        match (joined, tag) {
            (Some(del), _) => xml.append(del, run),
            (None, Some(tag)) => {
                let del = xml.fragment(&tag)?;
                xml.wrap(run, del);
            }
            _ => {}
        }
        mark_run_text(xml, run, true);
        Ok(())
    }

    /// Replaces a range with text that looks like the first character it replaces.
    pub fn replace_range(
        &mut self,
        at: &At,
        start: usize,
        end: usize,
        new: &str,
    ) -> Result<(), String> {
        let run = Run {
            text: new.to_owned(),
            format: TextFormat::default(),
        };
        if start >= end {
            return self.insert_runs(at, start, &[run]);
        }
        if new.is_empty() {
            return self.delete_range(at, start, end);
        }
        let para = self.para(at);
        self.check_offset(&para, start)?;
        self.check_offset(&para, end)?;
        if !self.track
            && is_plain(new)
            && let Some(piece) = para
                .pieces
                .iter()
                .find(|p| p.kind == PieceKind::Text && p.start <= start && end <= p.end)
            && self.docx.xml(&at.part).is(piece.node, "t")
        {
            let from = chars(&para.text[piece.start..start]);
            let to = chars(&para.text[piece.start..end]);
            splice(self.docx.xml_mut(&at.part), piece.node, from, to, new);
            return Ok(());
        }
        self.boundary(at, start)?;
        self.boundary(at, end)?;
        let para = self.para(at);
        let inside = |p: &&Piece| p.start >= start && p.end <= end && p.start < p.end;
        let Some(first) = para.pieces.iter().find(inside) else {
            return self.insert_runs(at, start, &[run]);
        };
        let base = para
            .pieces
            .iter()
            .filter(inside)
            .find(|p| is_text(p))
            .map(|p| p.run);
        let xml = self.docx.xml(&at.part);
        let last = para
            .pieces
            .iter()
            .filter(inside)
            .rfind(|p| xml.parent(p.run) == xml.parent(first.run))
            .unwrap_or(first);
        let (anchor, middle) = (last.run, last.end);
        let next = para
            .pieces
            .iter()
            .find(|p| p.start >= end && p.start < p.end)
            .map(|p| p.run);
        let length = para.text.len();
        self.insert_after_run(at, anchor, next, base, true, &[run])?;
        // The range can end in a link that the new text is not in, so there may be old text on
        // both sides of the new one.
        let added = self.para(at).text.len() - length;
        self.delete_range(at, middle + added, end + added)?;
        self.delete_range(at, start, middle)
    }

    pub fn format_range(
        &mut self,
        at: &At,
        start: usize,
        end: usize,
        f: &TextFormat,
    ) -> Result<(), String> {
        let para = self.para(at);
        let start = self.check_offset(&para, start)?;
        let end = self.check_offset(&para, end)?;
        if start >= end {
            if para.text.is_empty() {
                return self.format_mark(at, f);
            }
            return Ok(());
        }
        self.boundary(at, start)?;
        self.boundary(at, end)?;
        let para = self.para(at);
        let mut runs: Vec<NodeId> = Vec::new();
        for piece in &para.pieces {
            if piece.start >= start
                && piece.end <= end
                && piece.start < piece.end
                && !matches!(piece.kind, PieceKind::Math(_))
                && !runs.contains(&piece.run)
            {
                runs.push(piece.run);
            }
        }
        for run in &runs {
            self.format_run(&at.part, *run, f, true)?;
        }
        if let Some(link) = &f.link {
            self.set_link(at, &runs, link)?;
        }
        Ok(())
    }

    /// Formats the paragraph mark, which is what text typed into an empty paragraph looks like.
    fn format_mark(&mut self, at: &At, f: &TextFormat) -> Result<(), String> {
        let xml = self.docx.xml_mut(&at.part);
        let ppr = xml.ensure_first(at.node, "pPr")?;
        let props = format::ensure(xml, ppr, "rPr", PARA)?;
        format::text(xml, props, f)
    }

    fn set_link(&mut self, at: &At, runs: &[NodeId], link: &str) -> Result<(), String> {
        for run in runs {
            let xml = self.docx.xml(&at.part);
            let old = xml.ancestors(*run).find(|a| xml.is(*a, "hyperlink"));
            if let Some(old) = old {
                let xml = self.docx.xml_mut(&at.part);
                let mut child = *run;
                while let Some(parent) = xml.parent(child).filter(|p| *p != old) {
                    child = parent;
                }
                split_after(xml, old, child)?;
                let own = split_before(xml, old, child)?;
                xml.unwrap(own);
                self.plain_link_look(&at.part, *run);
            }
        }
        if format::is_none(link) {
            return Ok(());
        }
        let mut wrapper: Option<NodeId> = None;
        for run in runs {
            let xml = self.docx.xml(&at.part);
            let index = xml.index_in_parent(*run);
            let follows = wrapper.is_some_and(|w| {
                xml.parent(*run) == xml.parent(w)
                    && index > 0
                    && xml
                        .parent(*run)
                        .is_some_and(|p| xml.children(p)[index - 1] == w)
            });
            self.look_like_link(&at.part, *run)?;
            match wrapper.filter(|_| follows) {
                Some(w) => self.docx.xml_mut(&at.part).append(w, *run),
                None => {
                    let new = self.link_element(&at.part, link)?;
                    self.docx.xml_mut(&at.part).wrap(*run, new);
                    wrapper = Some(new);
                }
            }
        }
        Ok(())
    }

    /// Changes a paragraph's text and leaves the words that stay the same alone, with their
    /// formatting. Pictures, notes, and page breaks stay. Returns how many of those there are.
    pub fn set_text(&mut self, at: &At, new: &str) -> Result<usize, String> {
        let para = self.para(at);
        let old = para.text.clone();
        let new: String = new.chars().filter(|c| !is_kept(*c)).collect();
        let kept = old.chars().filter(|c| is_kept(*c)).count();
        let old_words = words(&old);
        let new_words = words(&new);
        let mut offsets = Vec::with_capacity(old_words.len() + 1);
        let mut total = 0;
        for word in &old_words {
            offsets.push(total);
            total += word.len();
        }
        offsets.push(total);
        let mut edits: Vec<(usize, usize, String)> = Vec::new();
        let ops =
            similar::capture_diff_slices(similar::Algorithm::Patience, &old_words, &new_words);
        let same: usize = ops
            .iter()
            .filter(|o| matches!(o, similar::DiffOp::Equal { .. }))
            .map(|o| {
                old_words[o.old_range()]
                    .iter()
                    .filter(|w| !w.trim().is_empty())
                    .count()
            })
            .sum();
        let words_before = old_words.iter().filter(|w| !w.trim().is_empty()).count();
        if same * 4 < words_before {
            // Mostly new text: one clean replacement reads better than scattered ones.
            edits.push((0, old.len(), new.clone()));
        } else {
            for op in ops {
                if !matches!(op, similar::DiffOp::Equal { .. }) {
                    let from = op.old_range();
                    edits.push((
                        offsets[from.start],
                        offsets[from.end],
                        new_words[op.new_range()].concat(),
                    ));
                }
            }
        }
        for (start, end, text) in edits.into_iter().rev() {
            self.replace_around(at, &old, start, end, &text)?;
        }
        Ok(kept)
    }

    /// Replaces a range but keeps the pictures, notes, and breaks in it.
    fn replace_around(
        &mut self,
        at: &At,
        old: &str,
        start: usize,
        end: usize,
        new: &str,
    ) -> Result<(), String> {
        let mut spans = Vec::new();
        let mut from = start;
        for (index, c) in old[start..end].char_indices() {
            if is_kept(c) {
                spans.push((from, start + index));
                from = start + index + c.len_utf8();
            }
        }
        spans.push((from, end));
        spans.retain(|s| s.0 < s.1);
        let Some(first) = spans.first().copied() else {
            return self.replace_range(at, start, start, new);
        };
        for span in spans.iter().skip(1).rev() {
            self.delete_range(at, span.0, span.1)?;
        }
        self.replace_range(at, first.0, first.1, new)
    }

    /// Ends the paragraph at `offset` and starts a new one with the rest. Returns the new one.
    pub fn split(&mut self, at: &At, offset: usize) -> Result<At, String> {
        let para = self.para(at);
        let offset = self.check_offset(&para, offset)?;
        self.boundary(at, offset)?;
        let para = self.para(at);
        let follow = (offset == para.text.len() && !para.text.is_empty())
            .then(|| {
                let styles = &self.docx.formats.styles;
                let own = styles.get(para.props.style.as_deref()?)?;
                own.next
                    .clone()
                    .filter(|n| *n != own.id && styles.get(n).is_some())
            })
            .flatten();
        let tracked = self.track.then(|| self.change_tag("ins"));
        let xml = self.docx.xml_mut(&at.part);
        let new = xml.fragment("<w:p/>")?;
        let old_props = xml.child(at.node, "pPr");
        if let Some(props) = old_props {
            let copy = xml.clone_subtree(props)?;
            for tag in ["sectPr", "pPrChange", "pageBreakBefore"] {
                xml.remove_all(copy, tag);
            }
            if let Some(mark) = xml.child(copy, "rPr") {
                for tag in MARKS.iter().chain(&["rPrChange"]) {
                    xml.remove_all(mark, tag);
                }
            }
            if let Some(style) = &follow {
                for child in xml.elements(copy).collect::<Vec<_>>() {
                    xml.detach(child);
                }
                format::put(
                    xml,
                    copy,
                    &format!(r#"<w:pStyle w:val="{}"/>"#, escape(style)),
                    PARA,
                )?;
            }
            xml.append(new, copy);
            // The section ends after the second half.
            if let Some(section) = xml.child(props, "sectPr") {
                let target = xml.ensure_first(new, "pPr")?;
                xml.put(target, section, PARA);
            }
        }
        let next = para
            .pieces
            .iter()
            .find(|p| p.start >= offset && p.start < p.end);
        if let Some(next) = next {
            let mut node = next.run;
            let before = para
                .pieces
                .iter()
                .rfind(|p| p.end <= offset && p.start < p.end);
            for span in field_spans(xml, at.node) {
                if span.contains(&node) && !before.is_some_and(|b| span.contains(&b.run)) {
                    node = span[0];
                }
            }
            while let Some(parent) = xml.parent(node).filter(|p| *p != at.node) {
                node = split_before(xml, parent, node)?;
            }
            let from = xml.index_in_parent(node);
            for child in xml.children_from(at.node, from) {
                xml.append(new, child);
            }
        }
        // The old end of the paragraph is the end of the second half.
        move_mark(xml, at.node, new)?;
        xml.insert_after(at.node, new);
        if let Some(tag) = tracked {
            if !has_original(xml, at.node) && (has_original(xml, new) || !is_inserted(xml, new)) {
                let old = settings_before(xml, at.node)?;
                self.record_settings(&at.part, new, old)?;
                let xml = self.docx.xml_mut(&at.part);
                if let Some(props) = xml.child(at.node, "pPr") {
                    xml.remove_all(props, "pPrChange");
                }
            }
            mark_paragraph(self.docx.xml_mut(&at.part), at.node, &tag)?;
        }
        self.docx.name_new_paragraphs(&at.part, new);
        Ok(At {
            part: at.part.clone(),
            node: new,
        })
    }

    /// Joins the next paragraph onto this one. Returns where they meet.
    pub fn join(&mut self, at: &At) -> Result<usize, String> {
        if self.next_paragraph(at).is_none() {
            return Err("There is no paragraph after this one to join.".into());
        }
        let meet = self.para(at).text.len();
        self.end_goes(at)?;
        Ok(meet)
    }

    /// The paragraph right after this one, or `None` when a table or nothing follows.
    pub(super) fn next_paragraph(&self, at: &At) -> Option<NodeId> {
        let xml = self.docx.xml(&at.part);
        xml.children(xml.parent(at.node)?)[xml.index_in_parent(at.node) + 1..]
            .iter()
            .copied()
            .find(|n| matches!(xml.tag(*n), "p" | "tbl" | "sdt" | "sectPr"))
            .filter(|n| xml.is(*n, "p"))
    }

    /// Takes away a paragraph's end, or marks it as deleted when it is not this author's own.
    pub(super) fn end_goes(&mut self, at: &At) -> Result<(), String> {
        let next = self.next_paragraph(at);
        if let Some(next) = next.filter(|_| !self.track || self.is_own_end(at)) {
            let keep = !self.para(at).text.is_empty();
            return self.absorb(&at.part, at.node, next, keep);
        }
        self.mark_end_deleted(at)
    }

    /// Whether this author added the paragraph's end in a tracked change.
    pub(super) fn is_own_end(&self, at: &At) -> bool {
        let xml = self.docx.xml(&at.part);
        xml.path(at.node, &["pPr", "rPr"])
            .is_some_and(|mark| xml.elements(mark).any(|n| self.is_own_insertion(xml, n)))
    }

    pub(super) fn mark_end_deleted(&mut self, at: &At) -> Result<(), String> {
        let xml = self.docx.xml(&at.part);
        let gone = xml.path(at.node, &["pPr", "rPr"]).is_some_and(|mark| {
            xml.elements(mark)
                .any(|n| matches!(xml.tag(n), "del" | "moveFrom"))
        });
        if gone {
            return Ok(());
        }
        let tag = self.change_tag("del");
        mark_paragraph(self.docx.xml_mut(&at.part), at.node, &tag)
    }

    /// Puts the next paragraph's content and end onto `node`, whose own end goes, with a section
    /// break in it. `keep` says that the settings of `node` stay, not those of `next`.
    pub(super) fn absorb(
        &mut self,
        part: &str,
        node: NodeId,
        next: NodeId,
        keep: bool,
    ) -> Result<(), String> {
        self.drop_section(part, node)?;
        let xml = self.docx.xml_mut(part);
        // The paragraph that is left when the changes are rejected has its settings from before.
        let original = if has_original(xml, node) {
            Some(node)
        } else {
            (has_original(xml, next) || !is_inserted(xml, next)).then_some(next)
        };
        let kept = if keep { node } else { next };
        let old = match original.filter(|o| self.track && *o != kept) {
            Some(original) => Some(settings_before(xml, original)?),
            None => None,
        };
        if keep {
            move_mark(xml, next, node)?;
            if let Some(section) = xml.path(next, &["pPr", "sectPr"]) {
                let props = xml.ensure_first(node, "pPr")?;
                xml.put(props, section, PARA);
            }
        } else {
            xml.remove_all(node, "pPr");
            if let Some(props) = xml.child(next, "pPr") {
                xml.insert(node, 0, props);
            }
        }
        for child in xml.children(next).to_vec() {
            if !xml.is(child, "pPr") {
                xml.append(node, child);
            }
        }
        xml.detach(next);
        match old {
            Some(old) => self.record_settings(part, node, old),
            None => Ok(()),
        }
    }

    /// Records what a paragraph's settings were, unless they are the same now.
    fn record_settings(&mut self, part: &str, node: NodeId, old: NodeId) -> Result<(), String> {
        let xml = self.docx.xml_mut(part);
        let recorded = xml.path(node, &["pPr", "pPrChange", "pPr"]);
        let now = settings(xml, node)?;
        if inner(xml, now) == inner(xml, old) {
            if let Some(props) = xml.child(node, "pPr") {
                xml.remove_all(props, "pPrChange");
            }
            return Ok(());
        }
        if recorded.is_some_and(|r| inner(xml, r) == inner(xml, old)) {
            return Ok(());
        }
        let tag = self.change_tag("pPrChange");
        let xml = self.docx.xml_mut(part);
        let change = xml.fragment(&tag)?;
        xml.append(change, old);
        let props = xml.ensure_first(node, "pPr")?;
        xml.put(props, change, PARA);
        Ok(())
    }
}

/// What says in a paragraph's settings that its end was inserted, deleted, or moved.
const MARKS: [&str; 4] = ["ins", "del", "moveFrom", "moveTo"];

/// Gives a paragraph the marks for a changed end that another one has.
fn move_mark(xml: &mut Xml, from: NodeId, to: NodeId) -> Result<(), String> {
    let marks = |xml: &Xml, para: NodeId| -> Vec<NodeId> {
        let props = xml.path(para, &["pPr", "rPr"]);
        props
            .into_iter()
            .flat_map(|p| xml.elements(p))
            .filter(|n| MARKS.contains(&xml.tag(*n)))
            .collect()
    };
    for old in marks(xml, to) {
        remove_property(xml, old);
    }
    for mark in marks(xml, from) {
        let props = xml.ensure_first(to, "pPr")?;
        let props = format::ensure(xml, props, "rPr", PARA)?;
        let old = xml.parent(mark);
        xml.put(props, mark, RUN);
        remove_empty(xml, old);
    }
    Ok(())
}

/// Takes out a property, and the ones around it that are empty then.
pub(super) fn remove_property(xml: &mut Xml, node: NodeId) {
    let parent = xml.parent(node);
    xml.detach(node);
    remove_empty(xml, parent);
}

fn remove_empty(xml: &mut Xml, mut node: Option<NodeId>) {
    while let Some(id) =
        node.filter(|n| matches!(xml.tag(*n), "rPr" | "pPr") && xml.elements(*n).next().is_none())
    {
        node = xml.parent(id);
        xml.detach(id);
    }
}

/// Whether a paragraph holds something that is not a tracked insertion.
pub(super) fn has_original(xml: &Xml, para: NodeId) -> bool {
    xml.descendants(para).into_iter().any(|n| {
        (xml.is(n, "m:oMath") || xml.is(n, "r") && !run_is_empty(xml, n))
            && !xml
                .ancestors(n)
                .take_while(|a| *a != para)
                .any(|a| matches!(xml.tag(a), "ins" | "moveTo"))
    })
}

/// Whether a paragraph's end is a tracked insertion.
fn is_inserted(xml: &Xml, para: NodeId) -> bool {
    xml.path(para, &["pPr", "rPr"]).is_some_and(|mark| {
        xml.child(mark, "ins")
            .or_else(|| xml.child(mark, "moveTo"))
            .is_some()
    })
}

/// A copy of a paragraph's settings, without those of its end.
fn settings(xml: &mut Xml, para: NodeId) -> Result<NodeId, String> {
    let copy = match xml.child(para, "pPr") {
        Some(props) => xml.clone_subtree(props)?,
        None => xml.fragment("<w:pPr/>")?,
    };
    for tag in ["rPr", "sectPr", "pPrChange"] {
        xml.remove_all(copy, tag);
    }
    Ok(copy)
}

/// The settings a paragraph had before a tracked change, or has.
fn settings_before(xml: &mut Xml, para: NodeId) -> Result<NodeId, String> {
    match xml.path(para, &["pPr", "pPrChange"]) {
        Some(change) => match xml.child(change, "pPr") {
            Some(old) => xml.clone_subtree(old),
            None => xml.fragment("<w:pPr/>"),
        },
        None => settings(xml, para),
    }
}

fn inner(xml: &Xml, node: NodeId) -> String {
    xml.elements(node).map(|n| xml.outer(n)).collect()
}

/// Marks a paragraph's end as inserted or deleted.
pub fn mark_paragraph(xml: &mut Xml, para: NodeId, change: &str) -> Result<(), String> {
    let props = xml.ensure_first(para, "pPr")?;
    let mark = format::ensure(xml, props, "rPr", PARA)?;
    format::put(xml, mark, change, RUN)
}

/// Splits text into words, spaces, and punctuation.
fn words(text: &str) -> Vec<&str> {
    let class = |c: char| {
        if is_kept(c) {
            3
        } else if c.is_alphanumeric() || matches!(c, '\'' | '\u{2019}') {
            0
        } else if c.is_whitespace() {
            1
        } else {
            2
        }
    };
    let mut out = Vec::new();
    let mut start = 0;
    let mut last = None;
    for (index, c) in text.char_indices() {
        let this = class(c);
        if last.is_some_and(|l| l != this || this >= 2) {
            out.push(&text[start..index]);
            start = index;
        }
        last = Some(this);
    }
    if start < text.len() {
        out.push(&text[start..]);
    }
    out
}
