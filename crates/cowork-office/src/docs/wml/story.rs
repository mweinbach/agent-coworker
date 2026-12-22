//! One run of paragraphs and tables: the body, a header, a note, a comment, or a text box.
//!
//! Text comes in first and [`Story::end_para`] says what kind of paragraph it was, the way .doc and
//! .rtf files store it. Tables work the same way: each paragraph says how many tables it is in, and
//! ends of cells and rows are marks after them.

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::sync::Arc;

use super::super::xml::escape;
use super::drawing::Drawing;
use super::props::{Chars, Para};
use super::tables::{self, FilledRow, Row};

/// Tables in tables past this depth are read as text of the last one that fits.
const MAX_TABLES: usize = 10;
const MAX_FIELDS: usize = 30;

/// Who made a tracked change and when.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Stamp {
    pub author: String,
    /// In the form `2020-01-31T12:00:00Z`.
    pub date: Option<String>,
}

/// The tracked changes something is part of.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Change {
    pub inserted: Option<Arc<Stamp>>,
    pub deleted: Option<Arc<Stamp>>,
}

impl Stamp {
    fn open(&self, tag: &str, next_id: &mut u32, out: &mut String) {
        *next_id += 1;
        let _ = write!(
            out,
            r#"<w:{tag} w:id="{next_id}" w:author="{}""#,
            escape(&self.author)
        );
        if let Some(date) = &self.date {
            let _ = write!(out, r#" w:date="{}""#, escape(date));
        }
    }
}

impl Change {
    /// The marks for a paragraph mark or a table row.
    pub(super) fn write_marks(&self, next_id: &mut u32, out: &mut String) {
        for (tag, stamp) in [("ins", &self.inserted), ("del", &self.deleted)] {
            if let Some(stamp) = stamp {
                stamp.open(tag, next_id, out);
                out.push_str("/>");
            }
        }
    }
}

/// How a piece of text looks and which changes it is part of.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Look {
    /// The children of `w:rPr`.
    pub xml: Arc<str>,
    pub change: Change,
}

impl Look {
    pub fn new(chars: &Chars, change: Change) -> Self {
        Self {
            xml: chars.xml().into(),
            change,
        }
    }
}

/// The body or the open cell at one depth of tables.
#[derive(Debug, Default)]
struct Level {
    blocks: String,
    cells: Vec<String>,
    rows: Vec<FilledRow>,
}

#[derive(Debug)]
pub struct Story {
    levels: Vec<Level>,
    /// Content of the paragraph being read.
    inline: String,
    /// The look of the run that is open.
    run: Option<Look>,
    /// The text element that is open.
    text: Option<&'static str>,
    /// For each open field, whether its result has begun.
    fields: Vec<bool>,
    media: BTreeSet<usize>,
    next_id: u32,
    /// About how much XML the finished paragraphs and rows come to.
    size: usize,
}

/// A story's XML and what it needs.
#[derive(Debug, Clone, Default)]
pub struct Finished {
    pub xml: String,
    /// The pictures in it.
    pub media: BTreeSet<usize>,
    /// The first id that is not used yet.
    pub next_id: u32,
}

impl Story {
    /// `next_id` comes from the story before this one, so that ids are used once in a document.
    pub fn new(next_id: u32) -> Self {
        Self {
            levels: vec![Level::default()],
            inline: String::new(),
            run: None,
            text: None,
            fields: Vec::new(),
            media: BTreeSet::new(),
            next_id,
            size: 0,
        }
    }

    /// Whether there is something in the paragraph that has not ended yet.
    pub fn has_text(&self) -> bool {
        !self.inline.is_empty()
    }

    /// The first id that is not used yet.
    pub fn next_id(&self) -> u32 {
        self.next_id
    }

    fn end_text(&mut self) {
        if let Some(tag) = self.text.take() {
            let _ = write!(self.inline, "</w:{tag}>");
        }
    }

    fn end_run(&mut self) {
        self.end_text();
        if let Some(look) = self.run.take() {
            self.inline.push_str("</w:r>");
            if look.change.deleted.is_some() {
                self.inline.push_str("</w:del>");
            }
            if look.change.inserted.is_some() {
                self.inline.push_str("</w:ins>");
            }
        }
    }

    fn start_run(&mut self, look: &Look) {
        if self.run.as_ref() == Some(look) {
            return;
        }
        self.end_run();
        for (tag, stamp) in [
            ("ins", &look.change.inserted),
            ("del", &look.change.deleted),
        ] {
            if let Some(stamp) = stamp {
                stamp.open(tag, &mut self.next_id, &mut self.inline);
                self.inline.push('>');
            }
        }
        self.inline.push_str("<w:r>");
        if !look.xml.is_empty() {
            let _ = write!(self.inline, "<w:rPr>{}</w:rPr>", look.xml);
        }
        self.run = Some(look.clone());
    }

    /// Adds an element to a run.
    fn element(&mut self, xml: &str, look: &Look) {
        self.start_run(look);
        self.end_text();
        self.inline.push_str(xml);
    }

    fn in_code(&self) -> bool {
        self.fields.iter().any(|in_result| !in_result)
    }

    /// Adds text. A tab, line feed, form feed (page break), vertical tab (column break), hyphen
    /// that does not break, and soft hyphen turn into their elements.
    pub fn text(&mut self, text: &str, look: &Look) {
        let tag = match (self.in_code(), look.change.deleted.is_some()) {
            (false, false) => "t",
            (false, true) => "delText",
            (true, false) => "instrText",
            (true, true) => "delInstrText",
        };
        let code = self.in_code();
        for c in text.chars() {
            let element = match c {
                _ if code => None,
                '\t' => Some("<w:tab/>"),
                '\n' => Some("<w:br/>"),
                '\u{c}' => Some(r#"<w:br w:type="page"/>"#),
                '\u{b}' => Some(r#"<w:br w:type="column"/>"#),
                '\u{2011}' => Some("<w:noBreakHyphen/>"),
                '\u{ad}' => Some("<w:softHyphen/>"),
                _ => None,
            };
            if let Some(element) = element {
                self.element(element, look);
                continue;
            }
            if matches!(c, '\u{0}'..='\u{1f}' | '\u{fffe}' | '\u{ffff}') {
                continue;
            }
            self.start_run(look);
            if self.text != Some(tag) {
                self.end_text();
                let _ = write!(self.inline, r#"<w:{tag} xml:space="preserve">"#);
                self.text = Some(tag);
            }
            match c {
                '&' => self.inline.push_str("&amp;"),
                '<' => self.inline.push_str("&lt;"),
                '>' => self.inline.push_str("&gt;"),
                c => self.inline.push(c),
            }
        }
    }

    /// A character of a symbol font.
    pub fn symbol(&mut self, font: &str, code: u16, look: &Look) {
        self.element(
            &format!(r#"<w:sym w:font="{}" w:char="{code:04X}"/>"#, escape(font)),
            look,
        );
    }

    /// Marks of fields have runs of their own, which is how readers expect them.
    fn field_mark(&mut self, kind: &str, look: &Look) {
        self.end_run();
        self.element(&format!(r#"<w:fldChar w:fldCharType="{kind}"/>"#), look);
        self.end_run();
    }

    pub fn begin_field(&mut self, look: &Look) {
        if self.fields.len() < MAX_FIELDS {
            self.fields.push(false);
            self.field_mark("begin", look);
        }
    }

    /// Ends the field's instruction; what follows is its result.
    pub fn separate_field(&mut self, look: &Look) {
        if self.fields.last() == Some(&false) {
            self.field_mark("separate", look);
            if let Some(in_result) = self.fields.last_mut() {
                *in_result = true;
            }
        }
    }

    pub fn end_field(&mut self, look: &Look) {
        if self.fields.pop().is_some() {
            self.field_mark("end", look);
        }
    }

    /// The mark in the text for a footnote or endnote. `custom` marks have their text after them.
    pub fn note_reference(&mut self, footnote: bool, id: usize, custom: bool, look: &Look) {
        let tag = if footnote { "footnote" } else { "endnote" };
        let custom = if custom {
            r#" w:customMarkFollows="1""#
        } else {
            ""
        };
        self.element(&format!(r#"<w:{tag}Reference{custom} w:id="{id}"/>"#), look);
    }

    /// The number at the start of a note's own text.
    pub fn note_mark(&mut self, footnote: bool, look: &Look) {
        self.element(
            if footnote {
                "<w:footnoteRef/>"
            } else {
                "<w:endnoteRef/>"
            },
            look,
        );
    }

    pub fn comment_reference(&mut self, id: usize) {
        self.element(
            &format!(r#"<w:commentReference w:id="{id}"/>"#),
            &Look::default(),
        );
    }

    pub fn begin_comment(&mut self, id: usize) {
        self.end_run();
        let _ = write!(self.inline, r#"<w:commentRangeStart w:id="{id}"/>"#);
    }

    pub fn end_comment(&mut self, id: usize) {
        self.end_run();
        let _ = write!(self.inline, r#"<w:commentRangeEnd w:id="{id}"/>"#);
    }

    pub fn begin_bookmark(&mut self, id: usize, name: &str) {
        self.end_run();
        let _ = write!(
            self.inline,
            r#"<w:bookmarkStart w:id="{id}" w:name="{}"/>"#,
            escape(name)
        );
    }

    pub fn end_bookmark(&mut self, id: usize) {
        self.end_run();
        let _ = write!(self.inline, r#"<w:bookmarkEnd w:id="{id}"/>"#);
    }

    pub fn drawing(&mut self, drawing: &Drawing, look: &Look) {
        let mut media = Vec::new();
        drawing.media(&mut media);
        self.media.extend(media);
        let xml = drawing.xml(&mut self.next_id);
        self.element(&xml, look);
    }

    /// Takes over the text of a box in this story and returns its paragraphs.
    pub fn take_in(&mut self, inner: Finished) -> String {
        self.media.extend(inner.media);
        self.next_id = self.next_id.max(inner.next_id);
        inner.xml
    }

    /// Opens and closes tables until the next paragraph is in `depth` of them.
    fn go_to(&mut self, depth: usize) {
        let depth = depth.min(MAX_TABLES);
        while self.levels.len() > depth + 1 {
            self.close_table();
        }
        while self.levels.len() <= depth {
            self.levels.push(Level::default());
        }
    }

    fn close_table(&mut self) {
        let Some(level) = self.levels.pop() else {
            return;
        };
        let mut out = String::new();
        tables::write(level.rows, &mut self.next_id, &mut out);
        // Cells of a row that never ended keep their text as paragraphs.
        level.cells.iter().for_each(|c| out.push_str(c));
        out.push_str(&level.blocks);
        if let Some(outer) = self.levels.last_mut() {
            outer.blocks.push_str(&out);
        }
    }

    /// Ends the paragraph being read. `depth` is the number of tables it is in, `mark` the look of
    /// its paragraph mark, and `section` the page setup of the section that ends with it.
    pub fn end_para(&mut self, depth: usize, para: &Para, mark: &Look, section: Option<&str>) {
        self.end_run();
        self.go_to(if section.is_some() { 0 } else { depth });
        let mut props = para.xml();
        let mut run = String::new();
        mark.change.write_marks(&mut self.next_id, &mut run);
        run.push_str(&mark.xml);
        if !run.is_empty() {
            let _ = write!(props, "<w:rPr>{run}</w:rPr>");
        }
        props.push_str(section.unwrap_or_default());
        let inline = std::mem::take(&mut self.inline);
        self.size += inline.len() + props.len() + 20;
        if let Some(level) = self.levels.last_mut() {
            let out = &mut level.blocks;
            out.push_str("<w:p>");
            if !props.is_empty() {
                let _ = write!(out, "<w:pPr>{props}</w:pPr>");
            }
            out.push_str(&inline);
            out.push_str("</w:p>");
        }
    }

    /// Ends the cell that the last paragraph is in.
    pub fn end_cell(&mut self, depth: usize) {
        if depth == 0 || depth > MAX_TABLES {
            return;
        }
        self.go_to(depth);
        if let Some(level) = self.levels.last_mut() {
            level.cells.push(std::mem::take(&mut level.blocks));
        }
    }

    pub fn end_row(&mut self, depth: usize, row: Row) {
        if depth == 0 || depth > MAX_TABLES {
            return;
        }
        self.go_to(depth);
        self.size += (row.cells.len() + 1) * 100;
        let Some(level) = self.levels.last_mut() else {
            return;
        };
        let mut cells = std::mem::take(&mut level.cells);
        if !level.blocks.is_empty() {
            cells.push(std::mem::take(&mut level.blocks));
        }
        let before = level.rows.last().map(|(r, _)| &r.table);
        let splits = before.is_some_and(|t| t.float != row.table.float || t.rtl != row.table.rtl);
        if splits {
            let rows = std::mem::take(&mut level.rows);
            let mut out = String::new();
            tables::write(rows, &mut self.next_id, &mut out);
            let outer = self.levels.len() - 2;
            self.levels[outer].blocks.push_str(&out);
        }
        if let Some(level) = self.levels.last_mut() {
            level.rows.push((row, cells));
        }
    }

    /// About how long the XML is so far.
    pub fn size(&self) -> usize {
        self.size + self.inline.len()
    }

    pub fn finish(mut self) -> Finished {
        while !self.fields.is_empty() {
            self.end_field(&Look::default());
        }
        self.end_run();
        if !self.inline.is_empty() {
            self.end_para(0, &Para::default(), &Look::default(), None);
        }
        self.go_to(0);
        let mut xml = self.levels.pop().map(|l| l.blocks).unwrap_or_default();
        if !xml.ends_with("</w:p>") {
            xml.push_str("<w:p/>");
        }
        Finished {
            xml,
            media: self.media,
            next_id: self.next_id,
        }
    }
}
