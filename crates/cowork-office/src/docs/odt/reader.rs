//! Goes through the text of a document.

use std::cell::OnceCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;

use crate::zip_guard::MAX_OOXML_TEXT_CHARS;

use super::super::convert::TOO_LONG;
use super::super::wml::{
    Change, Chars, Comment, Finished, ListUse, Look, Media, Note, Para, Stamp, Story, para_beyond,
    text_beyond,
};
use super::looks::Props;
use super::pages::{Masters, PAGES, Plan};
use super::styles::{Full, ListStyle, Named, Scope, Styles};
use super::values::{Node, attr, child, date, elements, text_of};

/// Elements inside each other. Real files stay far below this.
const MAX_DEPTH: usize = 60;
const MAX_USES: usize = 5000;
const MAX_NAMES: usize = 20_000;
/// XML of all parts together.
const MAX_XML: usize = 8 * MAX_OOXML_TEXT_CHARS;

/// The formatting of text at some place.
pub(super) struct Here {
    props: Props,
    /// The character style in force.
    run: Option<Rc<Named>>,
    /// The paragraph style, whose formatting the text has anyway.
    para: Option<Rc<Named>>,
    xml: OnceCell<Arc<str>>,
}

/// The list around a paragraph.
#[derive(Clone)]
struct Around<'a> {
    style: Option<&'a str>,
    list: Option<Rc<ListStyle>>,
    /// The number that paragraphs use for the list. It changes where the numbers start again.
    number: u32,
    level: usize,
}

/// A change that someone made while changes were tracked.
struct Region<'a> {
    stamp: Arc<Stamp>,
    /// The text that was deleted.
    deleted: Option<Node<'a>>,
}

pub struct Reader<'a, 'r> {
    pub(super) styles: &'r Styles<'a>,
    pub(super) picture: &'r mut dyn FnMut(&str) -> Option<Vec<u8>>,
    pub(super) scope: Scope,
    pub(super) story: Story,
    /// The number of tables around the text.
    pub(super) depth: usize,
    next_id: u32,
    written: usize,
    pub(super) is_full: bool,
    plan: Plan,
    /// Whether the last thing in the paragraph was a space. Several of them count as one.
    after_space: bool,
    /// Drawings that belong to the page, for the next paragraph.
    pub(super) waiting: Vec<Node<'a>>,
    /// Whether the next paragraph starts with the number of the note it is in.
    mark: Option<bool>,
    /// Whether the next paragraph starts a page, because the table that it begins does.
    pub(super) break_page: bool,
    pub(super) ends_with_text: bool,
    /// The width of the cell around the text.
    pub(super) room: Option<i32>,

    pub uses: Vec<ListUse>,
    /// The lists that were used so far, and the ones with an id of their own.
    used_lists: HashMap<usize, u32>,
    list_ids: HashMap<&'a str, u32>,
    outline: Option<u32>,

    pub media: Media,
    pub notes: [Vec<Note>; 2],
    pub comments: Vec<Comment>,
    /// The comments that say where they end.
    comment_ends: HashSet<&'a str>,
    comment_ids: HashMap<&'a str, usize>,
    bookmarks: HashMap<&'a str, usize>,
    regions: HashMap<&'a str, Region<'a>>,
    change: Change,
    pub tracks_changes: bool,
    pub skipped: usize,
    pub has_objects: bool,
}

fn stamp(node: Node<'_>) -> Stamp {
    let of = |name: &str| child(node, name).map(text_of);
    Stamp {
        author: of("creator").unwrap_or_default(),
        date: of("date").and_then(|d| date(&d)),
    }
}

impl<'a, 'r> Reader<'a, 'r> {
    pub fn new(
        styles: &'r Styles<'a>,
        content: Node<'a>,
        picture: &'r mut dyn FnMut(&str) -> Option<Vec<u8>>,
    ) -> Self {
        let named = |name: &'static str| {
            let nodes = content.descendants();
            nodes.filter(move |n| n.tag_name().name() == name)
        };
        let ends = named("annotation-end").filter_map(|n| attr(n, "name"));
        let mut regions = HashMap::new();
        for node in named("changed-region").take(MAX_NAMES) {
            let Some(kind) = elements(node).next() else {
                continue;
            };
            let region = Region {
                stamp: Arc::new(child(kind, "change-info").map(stamp).unwrap_or_default()),
                deleted: (kind.tag_name().name() == "deletion").then_some(kind),
            };
            if kind.tag_name().name() != "format-change"
                && let Some(id) = attr(node, "id")
            {
                regions.insert(id, region);
            }
        }
        let tracks = |n: Node<'_>| attr(n, "track-changes") == Some("true");
        Self {
            styles,
            picture,
            scope: Scope::Body,
            story: Story::new(1000),
            depth: 0,
            next_id: 1000,
            written: 0,
            is_full: false,
            plan: Plan::default(),
            after_space: true,
            waiting: Vec::new(),
            mark: None,
            break_page: false,
            ends_with_text: false,
            room: None,
            uses: Vec::new(),
            used_lists: HashMap::new(),
            list_ids: HashMap::new(),
            outline: None,
            media: Media::default(),
            notes: [Vec::new(), Vec::new()],
            comments: Vec::new(),
            comment_ends: ends.collect(),
            comment_ids: HashMap::new(),
            bookmarks: HashMap::new(),
            regions,
            change: Change::default(),
            tracks_changes: named("tracked-changes").any(tracks),
            skipped: 0,
            has_objects: false,
        }
    }

    /// The headers and footers of all page styles.
    pub fn bands(&mut self, masters: &mut Masters<'a>) -> Vec<(bool, Finished)> {
        let mut out = Vec::new();
        self.scope = Scope::Bands;
        for (at, is_header) in [(0, true), (1, false)] {
            for master in &mut masters.all {
                for page in 0..PAGES.len() {
                    let Some(node) = master.nodes[at][page] else {
                        continue;
                    };
                    let text = self.inner(|r| r.blocks(node, 0));
                    master.bands[at][page] = Some(out.len());
                    out.push((is_header, text));
                }
            }
            // Pages without one say so, since they would have that of the pages before.
            if out.iter().any(|b| b.0 == is_header) {
                masters.empty[at] = Some(out.len());
                out.push((is_header, Story::new(self.next_id).finish()));
            }
        }
        self.scope = Scope::Body;
        out
    }

    pub fn body(&mut self, body: Option<Node<'a>>, plan: Plan) -> Result<Finished, String> {
        self.plan = plan;
        let text = self.inner(|r| {
            if let Some(body) = body {
                r.blocks(body, 0);
            }
            if !r.waiting.is_empty() {
                // Drawings on the page of a document without text.
                r.empty_para(None);
            }
        });
        match self.is_full {
            true => Err(TOO_LONG.into()),
            false => Ok(text),
        }
    }

    /// Reads text that stands on its own, such as a note.
    pub(super) fn inner(&mut self, read: impl FnOnce(&mut Self)) -> Finished {
        let next_id = self.next_id.max(self.story.next_id());
        let story = std::mem::replace(&mut self.story, Story::new(next_id));
        let depth = std::mem::take(&mut self.depth);
        let change = std::mem::take(&mut self.change);
        let waiting = std::mem::take(&mut self.waiting);
        let after_space = std::mem::replace(&mut self.after_space, true);
        let room = self.room.take();
        // What is around it is not written yet, but counts for the limit.
        let around = story.size();
        self.written += around;
        read(self);
        self.written -= around;
        let out = std::mem::replace(&mut self.story, story).finish();
        self.depth = depth;
        self.change = change;
        self.waiting = waiting;
        self.after_space = after_space;
        self.room = room;
        self.next_id = self.next_id.max(out.next_id);
        self.written += out.xml.len();
        out
    }

    pub(super) fn check_size(&mut self) {
        let size = self.story.size();
        self.is_full |= size > MAX_OOXML_TEXT_CHARS || self.written + size > MAX_XML;
    }

    // --- Paragraphs and lists --------------------------------------------------------------

    pub(super) fn blocks(&mut self, parent: Node<'a>, nesting: usize) {
        self.is_full |= nesting > MAX_DEPTH;
        for node in elements(parent) {
            if self.is_full {
                return;
            }
            match node.tag_name().name() {
                "p" | "h" => self.paragraph(node, None, nesting),
                "list" => self.list(node, None, nesting),
                "table" => self.table(node, nesting),
                "frame" | "custom-shape" | "rect" | "ellipse" | "circle" | "line" | "g"
                | "connector" => self.waiting.push(node),
                "tracked-changes"
                | "forms"
                | "sequence-decls"
                | "variable-decls"
                | "user-field-decls"
                | "dde-connection-decls"
                | "scripts"
                | "table-of-content-source"
                | "soft-page-break" => {}
                "change" | "change-start" | "change-end" => {
                    let here = self.here(None);
                    self.mark_change(node, &here, None, nesting);
                }
                _ => self.blocks(node, nesting + 1),
            }
        }
    }

    fn add_use(
        &mut self,
        list: usize,
        changes: Vec<(u8, Option<i32>, Option<super::super::wml::ListLevel>)>,
    ) -> u32 {
        if self.uses.len() < MAX_USES {
            self.uses.push(ListUse { list, changes });
        }
        self.uses.len() as u32
    }

    /// The number for a list that begins here.
    fn begin_list(&mut self, node: Node<'a>, style: &ListStyle) -> u32 {
        let before = self.used_lists.get(&style.index).copied();
        let goes_on = match attr(node, "continue-list") {
            Some(id) => self.list_ids.get(id).copied(),
            None => before.filter(|_| attr(node, "continue-numbering") == Some("true")),
        };
        goes_on.unwrap_or_else(|| {
            let levels = &self.styles.lists[style.index].levels;
            // Lists of one style would count on otherwise.
            let again = levels
                .iter()
                .enumerate()
                .map(|(l, level)| (l as u8, Some(level.start), None));
            let changes = if before.is_some() {
                again.collect()
            } else {
                Vec::new()
            };
            self.add_use(style.index, changes)
        })
    }

    fn list(&mut self, node: Node<'a>, around: Option<&Around<'a>>, nesting: usize) {
        self.is_full |= nesting > MAX_DEPTH;
        let name = attr(node, "style-name");
        let mut here = match around {
            Some(around) if name.is_none_or(|n| around.style == Some(n)) => Around {
                level: (around.level + 1).min(8),
                ..around.clone()
            },
            _ => {
                let list = name.and_then(|n| self.styles.list_style(self.scope, n));
                let number = list.as_ref().map(|l| self.begin_list(node, l));
                Around {
                    style: name,
                    list,
                    number: number.unwrap_or(0),
                    level: around.map_or(0, |a| (a.level + 1).min(8)),
                }
            }
        };
        if let (Some(list), Some(id)) = (&here.list, attr(node, "id")) {
            self.used_lists.insert(list.index, here.number);
            self.list_ids.insert(id, here.number);
        } else if let Some(list) = &here.list {
            self.used_lists.insert(list.index, here.number);
        }
        for item in elements(node) {
            if self.is_full {
                return;
            }
            let start = attr(item, "start-value").and_then(|v| v.parse::<i32>().ok());
            if let (Some(start), Some(list)) = (start, here.list.clone()) {
                let change = (here.level as u8, Some(start.clamp(0, 32_767)), None);
                here.number = self.add_use(list.index, vec![change]);
                self.used_lists.insert(list.index, here.number);
            }
            let mut has_number = item.tag_name().name() == "list-header";
            for part in elements(item) {
                if self.is_full {
                    return;
                }
                match part.tag_name().name() {
                    "p" | "h" => {
                        self.paragraph(part, Some((&here, !has_number)), nesting);
                        has_number = true;
                    }
                    "list" => self.list(part, Some(&here), nesting + 1),
                    "table" => self.table(part, nesting),
                    "change" | "change-start" | "change-end" => {
                        let here = self.here(None);
                        self.mark_change(part, &here, None, nesting);
                    }
                    _ => {}
                }
            }
        }
    }

    /// Gives a paragraph its number and the indent that comes with it.
    fn apply_list(&self, para: &mut Para, full: &Full, list: &Around<'_>, has_number: bool) {
        let Some(style) = &list.list else {
            return;
        };
        let (left, first) = style.indents[list.level];
        let own = &full.own.para;
        let is_label = !matches!(
            self.styles.lists[style.index].levels[list.level].format,
            "none"
        );
        if has_number && is_label {
            para.list = Some((list.number, list.level as u8));
        }
        let all = full.props.para.left.unwrap_or(0);
        if self.styles.is_apple && own.left.is_some() {
            // The number stands at the first tab, and both are part of the paragraph's own indent.
            if has_number && !para.tabs.is_empty() {
                para.first = Some(para.tabs.remove(0).position.saturating_sub(all));
                para.left = Some(all);
            }
        } else if style.adds_up {
            let own_first = full.props.para.first.unwrap_or(0);
            if all != 0 || own_first != 0 || !has_number {
                para.left = Some(left.saturating_add(all));
                para.first = Some(if has_number {
                    first.saturating_add(own_first)
                } else {
                    own_first
                });
            }
        } else if own.left.is_none() && !has_number {
            (para.left, para.first) = (Some(left), Some(own.first.unwrap_or(0)));
        } else if own.left.is_some() || own.first.is_some() {
            para.left = Some(own.left.unwrap_or(left));
            para.first = Some(own.first.unwrap_or(first));
        }
    }

    /// The use of the list that numbers headings.
    fn outline(&mut self) -> Option<Around<'a>> {
        let list = self.styles.outline.clone()?;
        let number = match self.outline {
            Some(number) => number,
            None => self.add_use(list.index, Vec::new()),
        };
        self.outline = Some(number);
        Some(Around {
            style: None,
            list: Some(list),
            number,
            level: 0,
        })
    }

    fn paragraph(&mut self, node: Node<'a>, list: Option<(&Around<'a>, bool)>, nesting: usize) {
        let full = self
            .styles
            .full(self.scope, "paragraph", attr(node, "style-name"));
        let here = Here {
            props: full.props.clone(),
            run: None,
            para: full.named.clone(),
            xml: OnceCell::new(),
        };
        let nothing = Para::default();
        let under = full.named.as_ref().map_or(&nothing, |n| &n.para);
        let mut para = para_beyond(&full.props.whole_para(self.styles.is_apple), under);
        para.style = full.named.as_ref().map(|n| n.id.clone());
        let is_heading = node.tag_name().name() == "h";
        let level = attr(node, "outline-level").and_then(|l| l.parse::<u8>().ok());
        let level = level.unwrap_or(1).clamp(1, 9) - 1;
        if is_heading && under.outline != Some(level) {
            para.outline = Some(level);
        }
        if let Some((list, has_number)) = list {
            self.apply_list(&mut para, &full, list, has_number);
        } else if is_heading
            && attr(node, "is-list-header") != Some("true")
            && let Some(outline) = self.outline()
        {
            let here = Around {
                level: level.into(),
                ..outline
            };
            self.apply_list(&mut para, &full, &here, true);
        }
        let is_new = self.begins_page(node);
        match full.props.break_before {
            Some("page") if is_new => para.page_break_before = Some(true),
            Some("column") if is_new => self.write("\u{b}", &here),
            _ => {}
        }
        if std::mem::take(&mut self.break_page) {
            para.page_break_before = Some(true);
        }

        self.after_space = true;
        if let Some(footnote) = self.mark.take() {
            let look = self.raised(&here);
            self.story.note_mark(footnote, &look);
            self.write(" ", &here);
        }
        for drawing in std::mem::take(&mut self.waiting) {
            self.drawing(drawing, &here, nesting + 1);
        }
        self.inline(node, &here, Some(&para), nesting + 1);
        if full.props.break_after == Some("page") {
            self.write("\u{c}", &here);
        }
        let look = self.look(&here);
        let section = self.plan.ends.get(&node.id()).filter(|_| self.depth == 0);
        self.story
            .end_para(self.depth, &para, &look, section.map(String::as_str));
        self.ends_with_text = true;
        self.check_size();
    }

    /// Whether a page break in front of it has to be said. A new section has one anyway.
    pub(super) fn begins_page(&self, node: Node<'a>) -> bool {
        !self.plan.starts.contains(&node.id())
    }

    /// A paragraph without text, such as one that has to be after a table.
    pub(super) fn empty_para(&mut self, section: Option<&str>) {
        let here = self.here(None);
        for drawing in std::mem::take(&mut self.waiting) {
            self.drawing(drawing, &here, 0);
        }
        self.story
            .end_para(self.depth, &Para::default(), &Look::default(), section);
        self.ends_with_text = true;
    }

    /// Ends the section that a table is the last part of.
    pub(super) fn end_table(&mut self, node: Node<'a>) {
        if self.depth == 0
            && let Some(section) = self.plan.ends.get(&node.id()).cloned()
        {
            self.empty_para(Some(&section));
        }
    }

    // --- Text ------------------------------------------------------------------------------

    /// The formatting of text with a style, inside `around` or on its own.
    fn here(&self, around: Option<(&Here, Option<&'a str>)>) -> Here {
        let Some((around, name)) = around else {
            let full = self.styles.full(self.scope, "paragraph", None);
            return Here {
                props: full.props.clone(),
                run: None,
                para: full.named.clone(),
                xml: OnceCell::new(),
            };
        };
        let full = self.styles.full(self.scope, "text", name);
        Here {
            props: full.props.clone().over(&around.props),
            run: full.named.clone().or_else(|| around.run.clone()),
            para: around.para.clone(),
            xml: OnceCell::new(),
        }
    }

    pub(super) fn look(&self, here: &Here) -> Look {
        let xml = here.xml.get_or_init(|| {
            let para = here.para.as_ref().map_or(&self.styles.chars, |p| &p.chars);
            let run = here.run.as_ref();
            let mut chars = text_beyond(&here.props.chars, para, run.map(|r| &r.chars));
            chars.style = run.map(|r| r.id.clone());
            chars.xml().into()
        });
        Look {
            xml: xml.clone(),
            change: self.change.clone(),
        }
    }

    /// The look of a note's number.
    fn raised(&self, here: &Here) -> Look {
        let chars = Chars {
            vertical: Some("superscript"),
            ..here.props.chars.clone()
        };
        let para = here.para.as_ref().map_or(&self.styles.chars, |p| &p.chars);
        Look::new(&text_beyond(&chars, para, None), self.change.clone())
    }

    fn write(&mut self, text: &str, here: &Here) {
        let look = self.look(here);
        self.story.text(text, &look);
        self.check_size();
    }

    /// Text of the file. Line ends and spaces in it are one space, and none at the start.
    fn words(&mut self, text: &str, here: &Here) {
        let mut clean = String::with_capacity(text.len());
        for c in text.chars() {
            let is_space = matches!(c, ' ' | '\t' | '\n' | '\r');
            if !(is_space && self.after_space) {
                clean.push(if is_space { ' ' } else { c });
            }
            self.after_space = is_space;
        }
        if !clean.is_empty() {
            self.write(&clean, here);
        }
    }

    /// `para` is the paragraph around it, for deleted text that goes over several.
    pub(super) fn inline(
        &mut self,
        parent: Node<'a>,
        here: &Here,
        para: Option<&Para>,
        nesting: usize,
    ) {
        self.is_full |= nesting > MAX_DEPTH;
        for node in parent.children() {
            if self.is_full {
                return;
            }
            if let Some(text) = node.text().filter(|_| node.is_text()) {
                self.words(text, here);
            } else if node.is_element() {
                self.element(node, here, para, nesting);
            }
        }
    }

    fn element(&mut self, node: Node<'a>, here: &Here, para: Option<&Para>, nesting: usize) {
        let name = || attr(node, "name").unwrap_or_default();
        match node.tag_name().name() {
            "span" => {
                let own = self.here(Some((here, attr(node, "style-name"))));
                self.inline(node, &own, para, nesting + 1);
            }
            "a" => self.link(node, here, para, nesting),
            "s" => {
                let count = attr(node, "c").and_then(|c| c.parse().ok()).unwrap_or(1);
                self.write(&" ".repeat(count.min(1000)), here);
                self.after_space = false;
            }
            "tab" => self.mark(here, "\t"),
            "line-break" => self.mark(here, "\n"),
            "note" => self.note(node, here, nesting),
            "annotation" => self.comment(node, nesting),
            "annotation-end" => {
                if let Some(id) = self.comment_ids.remove(name()) {
                    self.story.end_comment(id);
                    self.story.comment_reference(id);
                }
            }
            "bookmark-start" | "reference-mark-start" => self.begin_bookmark(name()),
            "bookmark-end" | "reference-mark-end" => self.end_bookmark(name()),
            "bookmark" | "reference-mark" => {
                self.begin_bookmark(name());
                self.end_bookmark(name());
            }
            "change" | "change-start" | "change-end" => self.mark_change(node, here, para, nesting),
            "page-number" => {
                let code = match attr(node, "select-page") {
                    Some("previous" | "next") => None,
                    _ => Some(" PAGE ".to_owned()),
                };
                self.field(node, code, here, nesting);
            }
            "page-count" => self.field(node, Some(" NUMPAGES ".into()), here, nesting),
            kind @ ("date" | "time") if attr(node, "fixed") != Some("true") => {
                self.field(
                    node,
                    Some(format!(" {} ", kind.to_uppercase())),
                    here,
                    nesting,
                );
            }
            "sequence" => {
                // Word's names for these have no spaces.
                let code = format!(" SEQ {} ", name().replace(char::is_whitespace, "_"));
                self.field(node, Some(code), here, nesting);
            }
            "bookmark-ref" | "reference-ref" => {
                let kind = match attr(node, "reference-format") {
                    Some("page") => "PAGEREF",
                    _ => "REF",
                };
                let code =
                    attr(node, "ref-name").map(|n| format!(" {kind} {} \\h ", bookmark_name(n)));
                self.field(node, code, here, nesting);
            }
            "frame" | "custom-shape" | "rect" | "ellipse" | "circle" | "line" | "g"
            | "connector" => {
                self.drawing(node, here, nesting + 1);
                self.after_space = false;
            }
            "polygon" | "polyline" | "path" | "regular-polygon" => self.skipped += 1,
            "ruby-text" | "desc" | "title" | "script" | "soft-page-break" => {}
            _ => self.inline(node, here, para, nesting + 1),
        }
    }

    fn mark(&mut self, here: &Here, mark: &str) {
        self.write(mark, here);
        self.after_space = false;
    }

    /// A field with its code, or only what it shows when there is no code.
    fn field(&mut self, node: Node<'a>, code: Option<String>, here: &Here, nesting: usize) {
        let look = self.look(here);
        if let Some(code) = &code {
            self.story.begin_field(&look);
            self.story.text(code, &look);
            self.story.separate_field(&look);
        }
        self.inline(node, here, None, nesting + 1);
        if code.is_some() {
            self.story.end_field(&look);
        }
    }

    fn link(&mut self, node: Node<'a>, here: &Here, para: Option<&Para>, nesting: usize) {
        let own = self.here(Some((here, attr(node, "style-name"))));
        let address = attr(node, "href").unwrap_or_default();
        // Quotes and backslashes would end the address.
        let clean = |raw: &str| raw.replace('\\', "%5C").replace('"', "%22");
        let code = match address.strip_prefix('#') {
            _ if address.is_empty() => None,
            Some(place) => {
                let name = place.split('|').next().unwrap_or(place);
                Some(format!(
                    " HYPERLINK \\l \"{}\" ",
                    clean(&bookmark_name(name))
                ))
            }
            None => Some(format!(" HYPERLINK \"{}\" ", clean(address))),
        };
        let look = self.look(here);
        if let Some(code) = &code {
            self.story.begin_field(&look);
            self.story.text(code, &look);
            self.story.separate_field(&look);
        }
        self.inline(node, &own, para, nesting + 1);
        if code.is_some() {
            self.story.end_field(&look);
        }
    }

    fn note(&mut self, node: Node<'a>, here: &Here, nesting: usize) {
        let Some(body) = child(node, "note-body") else {
            return;
        };
        let footnote = attr(node, "note-class") != Some("endnote");
        let label = child(node, "note-citation").and_then(|c| attr(c, "label"));
        let text = self.inner(|r| {
            r.mark = Some(footnote);
            r.blocks(body, nesting + 1);
            r.mark = None;
        });
        let list = &mut self.notes[usize::from(!footnote)];
        list.push(Note { text });
        let id = list.len();
        let look = self.raised(here);
        self.story
            .note_reference(footnote, id, label.is_some(), &look);
        if let Some(label) = label {
            self.story.text(label, &look);
        }
        self.after_space = false;
    }

    fn comment(&mut self, node: Node<'a>, nesting: usize) {
        let text = self.inner(|r| {
            for part in elements(node) {
                match part.tag_name().name() {
                    "p" => r.paragraph(part, None, nesting + 1),
                    "list" => r.list(part, None, nesting + 1),
                    _ => {}
                }
            }
        });
        let id = self.comments.len();
        let initials = child(node, "creator-initials").or_else(|| child(node, "sender-initials"));
        self.comments.push(Comment {
            by: stamp(node),
            initials: initials.map(text_of).unwrap_or_default(),
            text,
        });
        match attr(node, "name").filter(|n| self.comment_ends.contains(n)) {
            Some(name) if self.comment_ids.insert(name, id).is_none() => {
                self.story.begin_comment(id)
            }
            _ => self.story.comment_reference(id),
        }
    }

    fn begin_bookmark(&mut self, name: &'a str) {
        let id = self.bookmarks.len();
        if !name.is_empty() && id < MAX_NAMES && !self.bookmarks.contains_key(name) {
            self.bookmarks.insert(name, id);
            self.story.begin_bookmark(id, &bookmark_name(name));
        }
    }

    fn end_bookmark(&mut self, name: &str) {
        if let Some(id) = self.bookmarks.get(name) {
            self.story.end_bookmark(*id);
        }
    }

    /// Where a tracked change begins or ends, or where text was deleted.
    fn mark_change(&mut self, node: Node<'a>, here: &Here, para: Option<&Para>, nesting: usize) {
        let region = attr(node, "change-id").and_then(|id| self.regions.get(id));
        let Some((stamp, deleted)) = region.map(|r| (r.stamp.clone(), r.deleted)) else {
            return;
        };
        match (node.tag_name().name(), deleted) {
            ("change-start", None) => self.change.inserted = Some(stamp),
            ("change-end", None) => self.change.inserted = None,
            ("change", Some(deleted)) if self.change.deleted.is_none() => {
                self.change.deleted = Some(stamp);
                let parts: Vec<_> = elements(deleted)
                    .filter(|n| matches!(n.tag_name().name(), "p" | "h"))
                    .collect();
                for (index, part) in parts.iter().enumerate() {
                    self.inline(*part, here, para, nesting + 1);
                    // Between blocks, all of them were paragraphs of their own.
                    if index + 1 < parts.len() || para.is_none() {
                        let look = self.look(here);
                        let nothing = Para::default();
                        self.story
                            .end_para(self.depth, para.unwrap_or(&nothing), &look, None);
                    }
                }
                self.change.deleted = None;
            }
            _ => {}
        }
    }
}

/// Word takes at most 40 letters, digits, and underscores.
fn bookmark_name(name: &str) -> String {
    let clean = name
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { '_' });
    clean.take(40).collect()
}
