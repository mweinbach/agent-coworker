//! Turns WordprocessingML into paragraphs and tables with resolved formatting.
//!
//! A paragraph's [`Para::text`] is the text people see: field results are in it, field codes and
//! deleted or hidden text are not, and a picture, note mark, or equation is one
//! [`OBJECT_CHAR`]. Offsets into it are what edits and the page layout use.

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;

use crate::render::Color;
use crate::render::text::OBJECT_CHAR;

use super::numbering::{Counters, Suffix, symbol_char};
use super::package::Relationship;
use super::props::{Border, Justify, ParaProps, RunProps, flag, shading, twips};
use super::shared::Ids;
use super::styles::{Borders, CellText, Formats, Margins, TableFormat, margins};
use super::xml::{NodeId, Xml};

/// Tables in tables and text boxes in text boxes past this depth are left out.
const MAX_NESTING: usize = 12;
pub const PAGE_BREAK: char = '\u{c}';
pub const COLUMN_BREAK: char = '\u{b}';

#[derive(Debug, Clone)]
pub enum Block {
    Para(Arc<Para>),
    Table(Arc<Table>),
}

impl Block {
    pub fn id(&self) -> &str {
        match self {
            Self::Para(p) => &p.id,
            Self::Table(t) => &t.id,
        }
    }

    pub fn node(&self) -> NodeId {
        match self {
            Self::Para(p) => p.node,
            Self::Table(t) => t.node,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Label {
    pub text: String,
    pub run: RunProps,
    pub suffix: Suffix,
    pub justify: Option<Justify>,
    pub bullet: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Change {
    pub id: String,
    pub insertion: bool,
    pub author: String,
    pub date: String,
}

#[derive(Debug, Clone, PartialEq)]
pub enum PieceKind {
    Text,
    Tab,
    /// A line, page, or column break; the character in the text says which.
    Break,
    Object(Arc<Object>),
    Footnote(String),
    Endnote(String),
    /// The number at the start of a note's own text.
    NoteMark,
    /// An equation as plain text.
    Math(String),
    /// A field that has no result yet. It has no characters in the paragraph's text.
    Field,
    /// Text removed in a tracked change. It has no characters in the paragraph's text.
    Deleted(String),
}

#[derive(Debug, Clone)]
pub struct Piece {
    /// Byte range in the paragraph's text.
    pub start: usize,
    pub end: usize,
    /// The `w:r`, or the equation.
    pub run: NodeId,
    /// The `w:t`, `w:tab`, or other element.
    pub node: NodeId,
    pub kind: PieceKind,
    pub props: Arc<RunProps>,
    /// An address, or `#name` for a place in the document.
    pub link: Option<Arc<str>>,
    /// The instruction of the innermost field this is a result of.
    pub field: Option<Arc<str>>,
    pub change: Option<Arc<Change>>,
}

#[derive(Debug, Clone)]
pub struct Para {
    pub id: String,
    pub node: NodeId,
    pub props: ParaProps,
    /// Formatting of the paragraph mark, used for an empty paragraph.
    pub mark: Arc<RunProps>,
    pub text: String,
    pub pieces: Vec<Piece>,
    pub label: Option<Label>,
    /// The `w:sectPr` when this paragraph ends a section.
    pub section: Option<NodeId>,
    pub mark_change: Option<Change>,
    /// Comments on this paragraph: id and byte range.
    pub comments: Vec<(String, usize, usize)>,
    pub bookmarks: Vec<(String, usize)>,
}

impl Para {
    /// Whether it has pictures or shapes.
    pub fn has_objects(&self) -> bool {
        let objects = |p: &Piece| matches!(p.kind, PieceKind::Object(_));
        self.pieces.iter().any(objects)
    }
}

#[derive(Debug, Clone)]
pub struct Cell {
    pub node: NodeId,
    /// First grid column and how many it covers.
    pub column: usize,
    pub span: usize,
    /// Rows covered. Zero for a cell merged into the one above.
    pub rows: usize,
    pub width: Option<f32>,
    pub margins: [f32; 4],
    pub borders: Borders,
    pub fill: Option<Color>,
    pub align: CellAlign,
    pub vertical_text: bool,
    pub blocks: Vec<Block>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CellAlign {
    #[default]
    Top,
    Center,
    Bottom,
}

#[derive(Debug, Clone)]
pub struct Row {
    pub node: NodeId,
    /// Points, and whether the row can grow.
    pub height: Option<(f32, bool)>,
    pub header: bool,
    pub cant_split: bool,
    pub cells: Vec<Cell>,
    pub change: Option<Change>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum TableWidth {
    Auto,
    Points(f32),
    /// A share of the space available, 0 to 1.
    Share(f32),
}

#[derive(Debug, Clone)]
pub struct Table {
    pub id: String,
    pub node: NodeId,
    pub style: Option<String>,
    pub grid: Vec<f32>,
    pub width: TableWidth,
    pub indent: f32,
    pub justify: Option<Justify>,
    pub fixed: bool,
    pub rows: Vec<Row>,
    /// Placed by `w:tblpPr` rather than in the text.
    pub float: Option<Anchor>,
    pub rtl: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Position {
    Offset(f32),
    Start,
    Center,
    End,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Relative {
    Page,
    Margin,
    Column,
    Paragraph,
    LeftMargin,
    RightMargin,
    TopMargin,
    BottomMargin,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wrap {
    None,
    Square,
    TopAndBottom,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Anchor {
    pub horizontal: (Relative, Position),
    pub vertical: (Relative, Position),
    pub wrap: Wrap,
    pub behind: bool,
    /// Space kept clear: top, left, bottom, right.
    pub distance: [f32; 4],
}

#[derive(Debug, Clone)]
pub struct Object {
    /// The `w:drawing`, `w:pict`, or `w:object`.
    pub node: NodeId,
    pub width: f32,
    pub height: f32,
    pub name: String,
    pub alt: String,
    pub anchor: Option<Anchor>,
    pub shapes: Vec<Shape>,
}

impl PartialEq for Object {
    fn eq(&self, other: &Self) -> bool {
        self.node == other.node
    }
}

/// One thing to draw inside an [`Object`], placed relative to its top left corner.
#[derive(Debug, Clone)]
pub struct Shape {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    /// Degrees clockwise.
    pub rotation: f32,
    pub flip: (bool, bool),
    pub kind: ShapeKind,
    pub fill: Option<Color>,
    pub line: Option<(Color, f32)>,
    /// Text box contents with insets: top, left, bottom, right.
    pub text: Vec<Block>,
    pub insets: [f32; 4],
    pub text_align: CellAlign,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ShapeKind {
    Picture {
        /// The part, or `None` for a picture that is linked or missing.
        part: Option<String>,
        /// Fractions cut from the top, left, bottom, and right.
        crop: [f32; 4],
    },
    /// A preset shape name such as `rect`.
    Preset(String),
    /// Something this module cannot draw, described for people.
    Other(&'static str),
}

/// A field being read. Complex fields can run over several paragraphs.
#[derive(Debug, Clone, Default, PartialEq)]
struct Field {
    code: String,
    in_result: bool,
    /// Where the field started: the paragraph and how many pieces it had.
    start: Option<(NodeId, usize)>,
}

/// Reads one part of the document in order.
pub struct ContentReader<'a> {
    pub formats: &'a Formats,
    pub xml: &'a Xml,
    pub rels: &'a [Relationship],
    pub ids: &'a Ids,
    pub counters: Counters,
    /// What the blocks before this one began and did not end.
    pub open: Open,
    /// The numbers given to list items so far, until someone takes them.
    pub numbers: Vec<Number>,
    /// Numbers that were worked out before, for the next list items.
    pub known_numbers: VecDeque<String>,
    depth: usize,
}

/// The number of a list item, with its list and level.
#[derive(Debug, Clone)]
pub struct Number {
    pub list: i64,
    pub level: usize,
    pub text: String,
}

/// Fields and comments that go on in the next block.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Open {
    fields: Vec<Field>,
    comments: Vec<String>,
}

impl Open {
    pub fn is_empty(&self) -> bool {
        self.fields.is_empty() && self.comments.is_empty()
    }
}

#[derive(Clone, Default)]
struct RunContext {
    link: Option<Arc<str>>,
    change: Option<Arc<Change>>,
    field: Option<Arc<str>>,
}

pub fn change(xml: &Xml, node: NodeId, insertion: bool) -> Change {
    let attr = |name: &str| xml.attr(node, name).unwrap_or_default().into_owned();
    Change {
        id: attr("id"),
        insertion,
        author: attr("author"),
        date: attr("date"),
    }
}

/// The address of a `HYPERLINK` field.
fn field_link(code: &str) -> Option<Arc<str>> {
    let rest = code.trim().strip_prefix("HYPERLINK")?;
    let mut words = Vec::new();
    let mut quoted = false;
    let mut word = String::new();
    for c in rest.chars() {
        match c {
            '"' => {
                if quoted {
                    words.push(std::mem::take(&mut word));
                }
                quoted = !quoted;
            }
            c if c.is_whitespace() && !quoted => {
                if !word.is_empty() {
                    words.push(std::mem::take(&mut word));
                }
            }
            c => word.push(c),
        }
    }
    if !word.is_empty() {
        words.push(word);
    }
    match words.iter().position(|w| w == "\\l") {
        Some(at) => Some(format!("#{}", words.get(at + 1)?).into()),
        None => words
            .into_iter()
            .find(|w| !w.starts_with('\\'))
            .map(Into::into),
    }
}

impl<'a> ContentReader<'a> {
    pub fn new(formats: &'a Formats, xml: &'a Xml, rels: &'a [Relationship], ids: &'a Ids) -> Self {
        Self {
            formats,
            xml,
            rels,
            ids,
            counters: Counters::default(),
            open: Open::default(),
            numbers: Vec::new(),
            known_numbers: VecDeque::new(),
            depth: 0,
        }
    }

    /// One paragraph on its own: list numbers and fields that began before it are not known.
    pub fn one_para(&mut self, node: NodeId) -> Para {
        self.para(node, None)
    }

    pub fn one_table(&mut self, node: NodeId) -> Table {
        self.table(node)
    }

    pub fn blocks(&mut self, parent: NodeId, cell: Option<&CellText>) -> Vec<Block> {
        let mut out = Vec::new();
        self.read_blocks(parent, cell, &mut out);
        out
    }

    fn read_blocks(&mut self, parent: NodeId, cell: Option<&CellText>, out: &mut Vec<Block>) {
        for node in self.xml.elements(parent) {
            self.read_child(node, cell, out);
        }
    }

    /// Reads one element among blocks, which can hold several of them.
    pub fn read_child(&mut self, node: NodeId, cell: Option<&CellText>, out: &mut Vec<Block>) {
        let xml = self.xml;
        match xml.tag(node) {
            "p" => out.push(Block::Para(Arc::new(self.para(node, cell)))),
            "tbl" if self.depth < MAX_NESTING => {
                self.depth += 1;
                out.push(Block::Table(Arc::new(self.table(node))));
                self.depth -= 1;
            }
            "sdt" => {
                if let Some(content) = xml.child(node, "sdtContent") {
                    self.read_blocks(content, cell, out);
                }
            }
            "customXml" | "ins" | "moveTo" => self.read_blocks(node, cell, out),
            "commentRangeStart" => self.open.comments.extend(self.id_of(node)),
            "commentRangeEnd" => {
                let id = self.id_of(node);
                self.open.comments.retain(|c| Some(c) != id.as_ref());
            }
            _ => {}
        }
    }

    fn id_of(&self, node: NodeId) -> Option<String> {
        self.xml.attr(node, "id").map(|v| v.into_owned())
    }

    fn para(&mut self, node: NodeId, cell: Option<&CellText>) -> Para {
        let xml = self.xml;
        let ppr = xml.child(node, "pPr");
        let direct = ppr.map_or_else(Default::default, |p| {
            ParaProps::read(xml, p, &self.formats.theme)
        });
        let resolved = self.formats.paragraph(direct, cell);
        let mark_node = ppr.and_then(|p| xml.child(p, "rPr"));
        let mark = mark_node.map_or_else(
            || resolved.run.clone(),
            |r| {
                let direct = RunProps::read(xml, r, &self.formats.theme);
                Arc::new(self.formats.run(direct, &resolved.run))
            },
        );
        let mark_change = mark_node.and_then(|r| {
            let deleted = xml.child(r, "del").or_else(|| xml.child(r, "moveFrom"));
            let added = xml.child(r, "ins").or_else(|| xml.child(r, "moveTo"));
            deleted
                .map(|n| change(xml, n, false))
                .or_else(|| added.map(|n| change(xml, n, true)))
        });
        let label = match resolved.para.num_id {
            Some(id) if id != 0 => {
                let level = resolved.para.num_level.unwrap_or(0);
                self.label(id, level, &mark)
            }
            _ => None,
        };
        let mut para = Para {
            id: self.ids.get(node).unwrap_or_default(),
            node,
            mark,
            text: String::new(),
            pieces: Vec::new(),
            label,
            section: ppr.and_then(|p| xml.child(p, "sectPr")),
            mark_change,
            comments: Vec::new(),
            bookmarks: Vec::new(),
            props: resolved.para,
        };
        let open_before = self.open.comments.clone();
        let mut started: Vec<(String, usize)> = open_before.into_iter().map(|c| (c, 0)).collect();
        let context = RunContext {
            field: self.field_code(),
            link: self.field_target(),
            change: None,
        };
        self.inline(node, &context, &resolved.run, &mut para, &mut started, 0);
        for (id, from) in started {
            para.comments.push((id, from, para.text.len()));
        }
        para
    }

    fn label(&mut self, num_id: i64, level: usize, mark: &RunProps) -> Option<Label> {
        let formats = self.formats;
        let definition = formats.numbering.level(num_id, level)?;
        let text = match self.known_numbers.pop_front() {
            Some(text) => text,
            None => self.counters.next(&formats.numbering, num_id, level)?,
        };
        self.numbers.push(Number {
            list: num_id,
            level,
            text: text.clone(),
        });
        let mut run = definition.run.clone().over(&RunProps {
            // Underlining the text does not underline its number.
            underline: None,
            highlight: None,
            ..mark.clone()
        });
        let font = run.font.clone().unwrap_or_default();
        let is_symbol = |f: &str| {
            let f = f.to_ascii_lowercase();
            f == "symbol" || f.contains("wingdings") || f.contains("webdings")
        };
        let private = text.chars().any(|c| ('\u{f000}'..='\u{f0ff}').contains(&c));
        let text = if is_symbol(&font) || private {
            run.font = Some("Arial".into());
            text.chars().map(|c| symbol_char(&font, c)).collect()
        } else {
            text
        };
        if run.hidden == Some(true) {
            return None;
        }
        Some(Label {
            text,
            run,
            suffix: definition.suffix,
            justify: definition.justify,
            bullet: definition.is_bullet(),
        })
    }

    fn in_code(&self) -> bool {
        self.open.fields.iter().any(|f| !f.in_result)
    }

    fn field_code(&self) -> Option<Arc<str>> {
        self.open.fields.last().map(|f| {
            f.code
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                .into()
        })
    }

    fn field_target(&self) -> Option<Arc<str>> {
        self.open
            .fields
            .iter()
            .rev()
            .find_map(|f| field_link(&f.code))
    }

    fn inline(
        &mut self,
        parent: NodeId,
        context: &RunContext,
        base: &RunProps,
        para: &mut Para,
        comments: &mut Vec<(String, usize)>,
        depth: usize,
    ) {
        if depth > 32 {
            return;
        }
        let xml = self.xml;
        for node in xml.elements(parent) {
            let mut inner = context.clone();
            match xml.tag(node) {
                "r" => {
                    self.run(node, context, base, para);
                    continue;
                }
                "hyperlink" => {
                    let target = xml.attr(node, "id").and_then(|id| {
                        let rel = self.rels.iter().find(|r| r.id == *id)?;
                        Some(rel.target.clone())
                    });
                    let anchor = xml.attr(node, "anchor").map(|a| format!("#{a}"));
                    inner.link = match (target, anchor) {
                        (Some(target), Some(anchor)) => Some(format!("{target}{anchor}").into()),
                        (target, anchor) => target.or(anchor).map(Into::into),
                    };
                }
                "ins" | "moveTo" => inner.change = Some(Arc::new(change(xml, node, true))),
                "del" | "moveFrom" => inner.change = Some(Arc::new(change(xml, node, false))),
                "fldSimple" => {
                    let code = xml.attr(node, "instr").unwrap_or_default().into_owned();
                    inner.link = field_link(&code).or(inner.link);
                    inner.field =
                        Some(code.split_whitespace().collect::<Vec<_>>().join(" ").into());
                }
                "sdt" => {
                    if let Some(content) = xml.child(node, "sdtContent") {
                        self.inline(content, context, base, para, comments, depth + 1);
                    }
                    continue;
                }
                "smartTag" | "customXml" | "dir" | "bdo" => {}
                "m:oMath" | "m:oMathPara" => {
                    let text = math_text(xml, node, 0);
                    let props = Arc::new(self.formats.run(RunProps::default(), base));
                    self.push(
                        para,
                        context,
                        &props,
                        (node, node),
                        PieceKind::Math(text),
                        OBJECT_CHAR.encode_utf8(&mut [0; 4]),
                    );
                    continue;
                }
                "commentRangeStart" => {
                    if let Some(id) = self.id_of(node) {
                        self.open.comments.push(id.clone());
                        comments.push((id, para.text.len()));
                    }
                    continue;
                }
                "commentRangeEnd" => {
                    let id = self.id_of(node);
                    self.open.comments.retain(|c| Some(c) != id.as_ref());
                    if let Some(at) = comments.iter().position(|c| Some(&c.0) == id.as_ref()) {
                        let (id, from) = comments.remove(at);
                        para.comments.push((id, from, para.text.len()));
                    }
                    continue;
                }
                "bookmarkStart" => {
                    if let Some(name) = xml.attr(node, "name") {
                        para.bookmarks.push((name.into_owned(), para.text.len()));
                    }
                    continue;
                }
                _ => continue,
            }
            let before = para.pieces.len();
            self.inline(node, &inner, base, para, comments, depth + 1);
            if xml.is(node, "fldSimple") && para.pieces.len() == before {
                let props = Arc::new(self.formats.run(RunProps::default(), base));
                self.push(para, &inner, &props, (node, node), PieceKind::Field, "");
            }
        }
    }

    fn push(
        &self,
        para: &mut Para,
        context: &RunContext,
        props: &Arc<RunProps>,
        (run, node): (NodeId, NodeId),
        kind: PieceKind,
        text: &str,
    ) {
        if self.in_code() {
            return;
        }
        let deleted = context.change.as_ref().is_some_and(|c| !c.insertion);
        let hidden = props.hidden == Some(true);
        let start = para.text.len();
        let kind = if deleted {
            PieceKind::Deleted(text.to_owned())
        } else if hidden {
            return;
        } else {
            para.text.push_str(text);
            kind
        };
        para.pieces.push(Piece {
            start,
            end: para.text.len(),
            run,
            node,
            kind,
            props: props.clone(),
            link: context.link.clone(),
            field: context.field.clone(),
            change: context.change.clone(),
        });
    }

    fn run(&mut self, run: NodeId, outer: &RunContext, base: &RunProps, para: &mut Para) {
        let xml = self.xml;
        let direct = xml.child(run, "rPr").map_or_else(Default::default, |r| {
            RunProps::read(xml, r, &self.formats.theme)
        });
        let props = Arc::new(self.formats.run(direct, base));
        let mut context = outer.clone();
        self.run_children(run, run, &mut context, outer, &props, para, 0);
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "recursion state for one call site"
    )]
    fn run_children(
        &mut self,
        parent: NodeId,
        run: NodeId,
        context: &mut RunContext,
        outer: &RunContext,
        props: &Arc<RunProps>,
        para: &mut Para,
        depth: usize,
    ) {
        let xml = self.xml;
        for node in xml.elements(parent) {
            if !self.open.fields.is_empty() {
                context.field = self.field_code();
                context.link = self.field_target().or_else(|| outer.link.clone());
            } else {
                context.field.clone_from(&outer.field);
                context.link.clone_from(&outer.link);
            }
            let object = OBJECT_CHAR.to_string();
            let mut add = |kind: PieceKind, text: &str| {
                self.push(para, context, props, (run, node), kind, text);
            };
            match xml.tag(node) {
                "t" | "delText" => {
                    let raw = xml.text(node);
                    let keeps = xml.attr(node, "xml:space").as_deref() == Some("preserve");
                    let text: String = raw
                        .chars()
                        .map(|c| {
                            if matches!(c, '\n' | '\r' | '\t') {
                                ' '
                            } else {
                                c
                            }
                        })
                        .collect();
                    let text = if keeps { &text } else { text.trim_matches(' ') };
                    let font = props.font.as_deref().unwrap_or_default();
                    if text.chars().any(|c| ('\u{f000}'..='\u{f0ff}').contains(&c)) {
                        let shown: String = text.chars().map(|c| symbol_char(font, c)).collect();
                        add(PieceKind::Text, &shown);
                    } else {
                        add(PieceKind::Text, text);
                    }
                }
                "tab" | "ptab" => add(PieceKind::Tab, "\t"),
                "br" => match xml.attr(node, "type").as_deref() {
                    Some("page") => add(PieceKind::Break, "\u{c}"),
                    Some("column") => add(PieceKind::Break, "\u{b}"),
                    _ => add(PieceKind::Break, "\n"),
                },
                "cr" => add(PieceKind::Break, "\n"),
                "noBreakHyphen" => add(PieceKind::Text, "\u{2011}"),
                "softHyphen" => add(PieceKind::Text, "\u{ad}"),
                "sym" => {
                    let code = xml
                        .attr(node, "char")
                        .and_then(|c| u32::from_str_radix(&c, 16).ok());
                    let font = xml.attr(node, "font").unwrap_or_default();
                    if let Some(c) = code.and_then(char::from_u32) {
                        let shown = symbol_char(&font, c);
                        add(PieceKind::Text, &shown.to_string());
                    }
                }
                "footnoteReference" => {
                    let id = xml.attr(node, "id").unwrap_or_default().into_owned();
                    add(PieceKind::Footnote(id), &object);
                }
                "endnoteReference" => {
                    let id = xml.attr(node, "id").unwrap_or_default().into_owned();
                    add(PieceKind::Endnote(id), &object);
                }
                "footnoteRef" | "endnoteRef" => add(PieceKind::NoteMark, &object),
                "drawing" | "pict" | "object" => {
                    if let Some(read) = self.object(node) {
                        self.push(
                            para,
                            context,
                            props,
                            (run, node),
                            PieceKind::Object(Arc::new(read)),
                            &object,
                        );
                    }
                }
                "fldChar" => match xml.attr(node, "fldCharType").as_deref() {
                    Some("begin") if self.open.fields.len() < 32 => self.open.fields.push(Field {
                        start: Some((para.node, para.pieces.len())),
                        ..Field::default()
                    }),
                    Some("separate") => {
                        if let Some(field) = self.open.fields.last_mut() {
                            field.in_result = true;
                        }
                    }
                    Some("end") => {
                        let code = self.field_code();
                        if let Some(field) = self.open.fields.pop()
                            && field.start == Some((para.node, para.pieces.len()))
                        {
                            context.field = code;
                            self.push(para, context, props, (run, node), PieceKind::Field, "");
                        }
                    }
                    _ => {}
                },
                "instrText" => {
                    if let Some(field) = self.open.fields.last_mut()
                        && !field.in_result
                        && field.code.len() < 4096
                    {
                        field.code.push_str(&xml.text(node));
                    }
                }
                "mc:AlternateContent" if depth < 4 => {
                    if let Some(branch) = pick_branch(xml, node) {
                        self.run_children(branch, run, context, outer, props, para, depth + 1);
                    }
                }
                "ruby" => {
                    for base in xml.all(node, "rubyBase").collect::<Vec<_>>() {
                        for inner in xml.all(base, "r").collect::<Vec<_>>() {
                            self.run(inner, outer, props, para);
                        }
                    }
                }
                _ => {}
            }
        }
    }

    // --- Tables -----------------------------------------------------------------------------

    fn table(&mut self, node: NodeId) -> Table {
        let xml = self.xml;
        let theme = &self.formats.theme;
        let styles = &self.formats.styles;
        let tpr = xml.child(node, "tblPr");
        let prop = |tag: &str| tpr.and_then(|t| xml.child(t, tag));
        let style = prop("tblStyle")
            .and_then(|s| xml.attr(s, "val"))
            .map(|v| v.into_owned())
            .filter(|s| styles.get(s).is_some());
        let used = style.clone().or_else(|| styles.default_table.clone());
        let mut format = used
            .as_deref()
            .map_or_else(TableFormat::default, |s| styles.table_format(s));
        if let Some(b) = prop("tblBorders") {
            format.borders = Borders::read(xml, b, theme).over(&format.borders);
        }
        if let Some(m) = prop("tblCellMar") {
            let own = margins(xml, m);
            for (own, under) in own.into_iter().zip(&mut format.margins) {
                *under = own.or(*under);
            }
        }
        let width_of = |node: NodeId| -> TableWidth {
            let raw = xml.attr(node, "w").unwrap_or_default();
            let kind = xml.attr(node, "type").unwrap_or_default();
            if &*kind == "auto" || &*kind == "nil" {
                return TableWidth::Auto;
            }
            if let Some(percent) = raw.strip_suffix('%') {
                return super::props::number(percent)
                    .map_or(TableWidth::Auto, |p| TableWidth::Share(p / 100.0));
            }
            if &*kind == "pct" {
                return super::props::number(&raw)
                    .map_or(TableWidth::Auto, |p| TableWidth::Share(p / 5000.0));
            }
            match twips(&raw) {
                Some(w) if w > 0.0 => TableWidth::Points(w),
                _ => TableWidth::Auto,
            }
        };
        let look = prop("tblLook").map_or([true, false, true, false, true, false], |look| {
            let bits = xml
                .attr(look, "val")
                .and_then(|v| u32::from_str_radix(&v, 16).ok())
                .unwrap_or(0);
            let bit = |name: &str, mask: u32| {
                xml.attr(look, name)
                    .map_or(bits & mask != 0, |v| super::props::on(Some(&v)))
            };
            [
                bit("firstRow", 0x20),
                bit("lastRow", 0x40),
                bit("firstColumn", 0x80),
                bit("lastColumn", 0x100),
                !bit("noHBand", 0x200),
                !bit("noVBand", 0x400),
            ]
        });
        let grid: Vec<f32> = xml
            .child(node, "tblGrid")
            .map(|g| {
                xml.all(g, "gridCol")
                    .take(512)
                    .map(|c| {
                        xml.attr(c, "w")
                            .and_then(|w| twips(&w))
                            .unwrap_or(0.0)
                            .max(0.0)
                    })
                    .collect()
            })
            .unwrap_or_default();

        let mut row_nodes = Vec::new();
        collect_rows(xml, node, &mut row_nodes, 0);
        let row_count = row_nodes.len();
        let bands = used
            .as_deref()
            .and_then(|s| styles.get(s))
            .map(|s| (s.row_band, s.column_band));
        let (row_band, column_band) = bands.unwrap_or((1, 1));
        let mut parts: HashMap<&'static str, Option<super::styles::TablePart>> = HashMap::new();
        let whole = used.as_deref().map(|s| {
            styles
                .chain(s)
                .iter()
                .fold(CellText::default(), |acc, s| CellText {
                    para: acc.para.over(&s.para),
                    run: acc.run.over(&s.run),
                })
        });
        let mut rows: Vec<Row> = Vec::with_capacity(row_count);
        let mut columns = grid.len();
        for (_, cells) in &row_nodes {
            columns = columns.max(cells.iter().map(|c| c.1).sum::<usize>());
        }
        // The row and cell that each column's vertical merge started in.
        let mut merging: Vec<Option<(usize, usize)>> = vec![None; columns.max(1) + 1];
        for (row_index, (row, cell_nodes)) in row_nodes.iter().enumerate() {
            let trpr = xml.child(*row, "trPr");
            let row_flag = |tag: &str| trpr.and_then(|t| flag(xml, t, tag)).unwrap_or(false);
            let before = trpr
                .and_then(|t| xml.val(t, "gridBefore"))
                .and_then(|v| v.parse::<usize>().ok())
                .unwrap_or(0)
                .min(columns);
            let height = trpr.and_then(|t| xml.child(t, "trHeight")).and_then(|h| {
                let points = twips(&xml.attr(h, "val")?)?.max(0.0);
                Some((points, xml.attr(h, "hRule").as_deref() == Some("exact")))
            });
            let row_borders = xml
                .child(*row, "tblPrEx")
                .and_then(|p| xml.child(p, "tblBorders"))
                .map(|b| Borders::read(xml, b, theme).over(&format.borders))
                .unwrap_or(format.borders);
            let mut column = before;
            let mut cells: Vec<Cell> = Vec::with_capacity(cell_nodes.len());
            for (cell, span) in cell_nodes {
                let tcpr = xml.child(*cell, "tcPr");
                let part = |tag: &str| tcpr.and_then(|t| xml.child(t, tag));
                let first_row = look[0] && row_index == 0;
                let last_row = look[1] && row_index + 1 == row_count && row_count > 1;
                let first_column = look[2] && column == 0;
                let last_column = look[3] && column + span >= columns;
                let band =
                    |index: usize, size: usize, first: &'static str, second: &'static str| {
                        if (index / size).is_multiple_of(2) {
                            first
                        } else {
                            second
                        }
                    };
                let mut names: Vec<&'static str> = Vec::new();
                for (applies, name) in [
                    (first_row && first_column, "nwCell"),
                    (first_row && last_column, "neCell"),
                    (last_row && first_column, "swCell"),
                    (last_row && last_column, "seCell"),
                    (first_row, "firstRow"),
                    (last_row, "lastRow"),
                    (first_column, "firstCol"),
                    (last_column, "lastCol"),
                ] {
                    if applies {
                        names.push(name);
                    }
                }
                let body_row = row_index - usize::from(look[0]).min(row_index);
                let body_column = column - usize::from(look[2]).min(column);
                if look[4] && !first_row && !last_row {
                    names.push(band(body_row, row_band, "band1Horz", "band2Horz"));
                }
                if look[5] && !first_column && !last_column {
                    names.push(band(body_column, column_band, "band1Vert", "band2Vert"));
                }
                names.push("wholeTable");
                let mut text = CellText::default();
                let mut borders = part("tcBorders")
                    .map_or_else(Borders::default, |b| Borders::read(xml, b, theme));
                let mut fill = tcpr.and_then(|t| shading(xml, t, theme));
                let edge = |this: Option<Border>, inside: Option<Border>, outer: bool| {
                    if outer { this } else { inside.or(this) }
                };
                for name in names {
                    let style_part = parts.entry(name).or_insert_with(|| {
                        used.as_deref().and_then(|s| styles.table_part(s, name))
                    });
                    let Some(style_part) = style_part else {
                        continue;
                    };
                    text.para = text.para.over(&style_part.para);
                    text.run = text.run.over(&style_part.run);
                    fill = fill.or(style_part.fill);
                    // A row's outer sides are the table's, so its cells meet at the inside border.
                    let b = &style_part.borders;
                    let row_part =
                        matches!(name, "firstRow" | "lastRow" | "band1Horz" | "band2Horz");
                    let col_part =
                        matches!(name, "firstCol" | "lastCol" | "band1Vert" | "band2Vert");
                    let whole_part = name == "wholeTable";
                    let left_edge = column == 0 || col_part || !(row_part || whole_part);
                    let right_edge =
                        column + span >= columns || col_part || !(row_part || whole_part);
                    let top_edge = row_index == 0 || row_part || !(col_part || whole_part);
                    let bottom_edge =
                        row_index + 1 == row_count || row_part || !(col_part || whole_part);
                    borders = borders.over(&Borders {
                        top: edge(b.top, b.inside_h, top_edge),
                        bottom: edge(b.bottom, b.inside_h, bottom_edge),
                        left: edge(b.left, b.inside_v, left_edge),
                        right: edge(b.right, b.inside_v, right_edge),
                        inside_h: None,
                        inside_v: None,
                    });
                }
                if let Some(whole) = &whole {
                    text.para = text.para.over(&whole.para);
                    text.run = text.run.over(&whole.run);
                }
                fill = fill.or(format.fill);
                let table_edge = |outer: Option<Border>, inside: Option<Border>, is_outer: bool| {
                    if is_outer { outer } else { inside }
                };
                borders = borders.over(&Borders {
                    top: table_edge(row_borders.top, row_borders.inside_h, row_index == 0),
                    bottom: table_edge(
                        row_borders.bottom,
                        row_borders.inside_h,
                        row_index + 1 == row_count,
                    ),
                    left: table_edge(row_borders.left, row_borders.inside_v, column == 0),
                    right: table_edge(
                        row_borders.right,
                        row_borders.inside_v,
                        column + span >= columns,
                    ),
                    inside_h: None,
                    inside_v: None,
                });
                let own_margins: Margins =
                    part("tcMar").map_or_else(Default::default, |m| margins(xml, m));
                let margin = |side: usize, usual: f32| {
                    own_margins[side].or(format.margins[side]).unwrap_or(usual)
                };
                let continues = part("vMerge")
                    .is_some_and(|m| xml.attr(m, "val").as_deref() != Some("restart"));
                let starts = part("vMerge").is_some() && !continues;
                let mut covered = 1;
                if continues && let Some((r, c)) = merging[column.min(columns)] {
                    if let Some(origin) = rows.get_mut(r).and_then(|r: &mut Row| r.cells.get_mut(c))
                    {
                        origin.rows += 1;
                        // The bottom border of a merged cell is the one of its last row.
                        origin.borders.bottom = borders.bottom;
                    }
                    covered = 0;
                }
                if !continues {
                    for slot in merging.iter_mut().skip(column).take(*span) {
                        *slot = starts.then_some((row_index, cells.len()));
                    }
                }
                let blocks = self.blocks(*cell, Some(&text));
                cells.push(Cell {
                    node: *cell,
                    column,
                    span: *span,
                    rows: covered,
                    width: part("tcW").and_then(|w| match width_of(w) {
                        TableWidth::Points(w) => Some(w),
                        _ => None,
                    }),
                    margins: [
                        margin(0, 0.0),
                        margin(1, 5.4),
                        margin(2, 0.0),
                        margin(3, 5.4),
                    ],
                    borders,
                    fill: fill.flatten(),
                    align: match part("vAlign").and_then(|v| xml.attr(v, "val")).as_deref() {
                        Some("center") => CellAlign::Center,
                        Some("bottom") => CellAlign::Bottom,
                        _ => CellAlign::Top,
                    },
                    vertical_text: part("textDirection")
                        .and_then(|v| xml.attr(v, "val"))
                        .is_some_and(|v| matches!(&*v, "tbRl" | "btLr" | "tbRlV" | "btLrV")),
                    blocks,
                });
                column += span;
            }
            let row_change = trpr.and_then(|t| {
                let deleted = xml.child(t, "del").map(|n| change(xml, n, false));
                deleted.or_else(|| xml.child(t, "ins").map(|n| change(xml, n, true)))
            });
            rows.push(Row {
                node: *row,
                height,
                header: row_flag("tblHeader"),
                cant_split: row_flag("cantSplit"),
                cells,
                change: row_change,
            });
        }
        Table {
            id: table_id(xml, self.ids, node),
            node,
            style,
            grid,
            width: prop("tblW").map_or(TableWidth::Auto, width_of),
            indent: prop("tblInd")
                .and_then(|i| twips(&xml.attr(i, "w")?))
                .or(format.indent)
                .unwrap_or(0.0),
            justify: prop("jc").and_then(|j| match xml.attr(j, "val").as_deref() {
                Some("center") => Some(Justify::Center),
                Some("right" | "end") => Some(Justify::Right),
                _ => None,
            }),
            fixed: prop("tblLayout")
                .and_then(|l| xml.attr(l, "type"))
                .as_deref()
                == Some("fixed"),
            rows,
            float: prop("tblpPr").map(|p| table_anchor(xml, p)),
            rtl: tpr
                .and_then(|t| flag(xml, t, "bidiVisual"))
                .unwrap_or(false),
        }
    }

    // --- Drawings ---------------------------------------------------------------------------

    fn target(&self, id: &str) -> Option<String> {
        let rel = self.rels.iter().find(|r| r.id == id && !r.external)?;
        Some(rel.target.clone())
    }

    fn object(&mut self, node: NodeId) -> Option<Object> {
        let xml = self.xml;
        if !xml.is(node, "drawing") {
            return self.vml(node);
        }
        let frame = xml
            .elements(node)
            .find(|n| matches!(xml.tag(*n), "wp:inline" | "wp:anchor"))?;
        let extent = xml.child(frame, "wp:extent")?;
        let size = |name: &str| {
            xml.attr(extent, name)
                .and_then(|v| super::props::emu(&v))
                .unwrap_or(0.0)
                .max(0.0)
        };
        let (width, height) = (size("cx"), size("cy"));
        let doc = xml.child(frame, "wp:docPr");
        let text = |name: &str| {
            doc.and_then(|d| xml.attr(d, name))
                .unwrap_or_default()
                .into_owned()
        };
        let data = xml.path(frame, &["a:graphic", "a:graphicData"]);
        let mut shapes = Vec::new();
        for item in data.into_iter().flat_map(|d| xml.elements(d)) {
            self.shape(item, (0.0, 0.0, width, height), &mut shapes, 0);
        }
        Some(Object {
            node,
            width,
            height,
            name: text("name"),
            alt: text("descr"),
            anchor: xml
                .is(frame, "wp:anchor")
                .then(|| drawing_anchor(xml, frame)),
            shapes,
        })
    }

    fn shape(
        &mut self,
        node: NodeId,
        area: (f32, f32, f32, f32),
        out: &mut Vec<Shape>,
        depth: usize,
    ) {
        if depth > 6 || out.len() > 2000 {
            return;
        }
        let xml = self.xml;
        let theme = &self.formats.theme;
        let (x, y, width, height) = area;
        let mut shape = Shape {
            x,
            y,
            width,
            height,
            rotation: 0.0,
            flip: (false, false),
            kind: ShapeKind::Other("drawing"),
            fill: None,
            line: None,
            text: Vec::new(),
            insets: [3.6, 7.2, 3.6, 7.2],
            text_align: CellAlign::Top,
        };
        let props = xml
            .child(node, "pic:spPr")
            .or_else(|| xml.child(node, "wps:spPr"))
            .or_else(|| xml.child(node, "wpg:grpSpPr"));
        if let Some(transform) = props.and_then(|p| xml.child(p, "a:xfrm")) {
            let raw = xml
                .attr(transform, "rot")
                .and_then(|v| super::props::number(&v));
            shape.rotation = raw.unwrap_or(0.0) / 60_000.0;
            let flipped = |name: &str| {
                xml.attr(transform, name)
                    .is_some_and(|v| super::props::on(Some(&v)))
            };
            shape.flip = (flipped("flipH"), flipped("flipV"));
        }
        match xml.tag(node) {
            "pic:pic" => {
                let blip = xml.path(node, &["pic:blipFill", "a:blip"]);
                let crop = xml.path(node, &["pic:blipFill", "a:srcRect"]);
                let cut = |name: &str| {
                    crop.and_then(|c| xml.attr(c, name))
                        .and_then(|v| super::props::number(&v))
                        .map_or(0.0, |v| (v / 100_000.0).clamp(0.0, 0.99))
                };
                shape.kind = ShapeKind::Picture {
                    part: blip
                        .and_then(|b| xml.attr(b, "embed"))
                        .and_then(|id| self.target(&id)),
                    crop: [cut("t"), cut("l"), cut("b"), cut("r")],
                };
                shape.line = props.and_then(|p| outline(xml, p, theme));
                out.push(shape);
            }
            "wps:wsp" => {
                let preset = props
                    .and_then(|p| xml.child(p, "a:prstGeom"))
                    .and_then(|g| xml.attr(g, "prst"));
                shape.kind =
                    ShapeKind::Preset(preset.map_or_else(|| "rect".into(), |v| v.into_owned()));
                let style = xml.child(node, "wps:style");
                let themed = |tag: &str| {
                    let reference = style.and_then(|s| xml.child(s, tag))?;
                    if xml.attr(reference, "idx").as_deref() == Some("0") {
                        return None;
                    }
                    theme.drawing_color(xml, reference)
                };
                if let Some(p) = props {
                    shape.fill = if xml.child(p, "a:noFill").is_some() {
                        None
                    } else if let Some(fill) = xml.child(p, "a:solidFill") {
                        theme.drawing_color(xml, fill)
                    } else if let Some(stop) = xml.path(p, &["a:gradFill", "a:gsLst", "a:gs"]) {
                        theme.drawing_color(xml, stop)
                    } else {
                        themed("a:fillRef")
                    };
                    shape.line = match xml.child(p, "a:ln") {
                        Some(line) if xml.child(line, "a:noFill").is_some() => None,
                        _ => outline(xml, p, theme).or_else(|| Some((themed("a:lnRef")?, 1.0))),
                    };
                }
                let body = xml.child(node, "wps:bodyPr");
                let inset = |name: &str, usual: f32| {
                    body.and_then(|b| xml.attr(b, name))
                        .and_then(|v| super::props::emu(&v))
                        .unwrap_or(usual)
                        .max(0.0)
                };
                shape.insets = [
                    inset("tIns", 3.6),
                    inset("lIns", 7.2),
                    inset("bIns", 3.6),
                    inset("rIns", 7.2),
                ];
                shape.text_align = match body.and_then(|b| xml.attr(b, "anchor")).as_deref() {
                    Some("ctr") => CellAlign::Center,
                    Some("b") => CellAlign::Bottom,
                    _ => CellAlign::Top,
                };
                if let Some(content) = xml.path(node, &["wps:txbx", "txbxContent"]) {
                    let color = style
                        .and_then(|s| xml.child(s, "a:fontRef"))
                        .and_then(|f| theme.drawing_color(xml, f));
                    shape.text = self.box_text(content, color);
                }
                out.push(shape);
            }
            "wpg:wgp" | "wpg:grpSp" => {
                let transform = props.and_then(|p| xml.child(p, "a:xfrm"));
                let pair = |tag: &str, a: &str, b: &str| {
                    let node = xml.child(transform?, tag)?;
                    Some((
                        super::props::emu(&xml.attr(node, a)?)?,
                        super::props::emu(&xml.attr(node, b)?)?,
                    ))
                };
                let origin = pair("a:chOff", "x", "y").unwrap_or((0.0, 0.0));
                let extent = pair("a:chExt", "cx", "cy").unwrap_or((width, height));
                let scale = (
                    if extent.0 > 0.0 {
                        width / extent.0
                    } else {
                        1.0
                    },
                    if extent.1 > 0.0 {
                        height / extent.1
                    } else {
                        1.0
                    },
                );
                for child in xml.elements(node).collect::<Vec<_>>() {
                    let place = ["pic:spPr", "wps:spPr", "wpg:grpSpPr"]
                        .iter()
                        .find_map(|t| xml.path(child, &[t, "a:xfrm"]));
                    let Some(place) = place else {
                        continue;
                    };
                    let read = |tag: &str, a: &str, b: &str| {
                        let node = xml.child(place, tag)?;
                        Some((
                            super::props::emu(&xml.attr(node, a)?)?,
                            super::props::emu(&xml.attr(node, b)?)?,
                        ))
                    };
                    let (Some(at), Some(size)) =
                        (read("a:off", "x", "y"), read("a:ext", "cx", "cy"))
                    else {
                        continue;
                    };
                    let area = (
                        x + (at.0 - origin.0) * scale.0,
                        y + (at.1 - origin.1) * scale.1,
                        size.0 * scale.0,
                        size.1 * scale.1,
                    );
                    self.shape(child, area, out, depth + 1);
                }
            }
            "c:chart" => {
                shape.kind = ShapeKind::Other("chart");
                out.push(shape);
            }
            tag => {
                shape.kind = ShapeKind::Other(if tag.contains("relIds") {
                    "diagram"
                } else {
                    "drawing"
                });
                out.push(shape);
            }
        }
    }

    fn box_text(&mut self, content: NodeId, color: Option<Color>) -> Vec<Block> {
        if self.depth >= MAX_NESTING {
            return Vec::new();
        }
        self.depth += 1;
        // A text box is separate from the field and comments around it.
        let fields = std::mem::take(&mut self.open.fields);
        let comments = std::mem::take(&mut self.open.comments);
        let text = CellText {
            para: ParaProps::default(),
            run: RunProps {
                color: color.map(Some),
                ..RunProps::default()
            },
        };
        let blocks = self.blocks(content, Some(&text));
        self.open.fields = fields;
        self.open.comments = comments;
        self.depth -= 1;
        blocks
    }

    /// The older drawing format, used for pictures, text boxes, and embedded objects.
    fn vml(&mut self, node: NodeId) -> Option<Object> {
        let xml = self.xml;
        let mut found = None;
        for id in xml.descendants(node) {
            if matches!(
                xml.tag(id),
                "v:shape" | "v:rect" | "v:roundrect" | "v:oval" | "v:line"
            ) {
                found = Some(id);
                break;
            }
        }
        let item = found?;
        let style = xml.attr(item, "style").unwrap_or_default().into_owned();
        let css = |name: &str| {
            style.split(';').find_map(|part| {
                let (key, value) = part.split_once(':')?;
                (key.trim() == name).then(|| value.trim().to_owned())
            })
        };
        let length = |name: &str| {
            let raw = css(name)?;
            match raw.strip_suffix("px") {
                Some(px) => super::props::number(px).map(|v| v * 0.75),
                None if raw.ends_with(char::is_alphabetic) => twips(&raw),
                None => super::props::number(&raw).map(|v| v / 12_700.0),
            }
            .filter(|v| v.is_finite())
        };
        let width = length("width").unwrap_or(0.0).clamp(0.0, 5000.0);
        let height = length("height").unwrap_or(0.0).clamp(0.0, 5000.0);
        let picture = xml.child(item, "v:imagedata");
        let content = xml.path(item, &["v:textbox", "txbxContent"]);
        let hex = |name: &str| xml.attr(item, name).and_then(|c| Color::from_hex(&c));
        let is_off = |name: &str| {
            xml.attr(item, name)
                .is_some_and(|v| matches!(&*v, "f" | "false" | "0"))
        };
        let kind = if let Some(picture) = picture {
            ShapeKind::Picture {
                part: xml.attr(picture, "id").and_then(|id| self.target(&id)),
                crop: [0.0; 4],
            }
        } else {
            ShapeKind::Preset(
                match xml.tag(item) {
                    "v:oval" => "ellipse",
                    "v:roundrect" => "roundRect",
                    "v:line" => "line",
                    _ => "rect",
                }
                .into(),
            )
        };
        let is_picture = matches!(kind, ShapeKind::Picture { .. });
        let text = content.map_or_else(Vec::new, |c| self.box_text(c, None));
        // Word art and freeform paths have no simple form.
        let freeform = !is_picture && text.is_empty() && xml.tag(item) == "v:shape";
        let kind = if freeform {
            ShapeKind::Other("WordArt")
        } else {
            kind
        };
        let absolute = css("position").as_deref() == Some("absolute");
        Some(Object {
            node,
            width,
            height,
            name: xml.attr(item, "id").unwrap_or_default().into_owned(),
            alt: xml.attr(item, "alt").unwrap_or_default().into_owned(),
            anchor: absolute.then(|| Anchor {
                horizontal: (
                    match css("mso-position-horizontal-relative").as_deref() {
                        Some("page") => Relative::Page,
                        Some("margin") => Relative::Margin,
                        _ => Relative::Column,
                    },
                    match css("mso-position-horizontal").as_deref() {
                        Some("center") => Position::Center,
                        Some("right") => Position::End,
                        Some("left") => Position::Start,
                        _ => Position::Offset(length("margin-left").unwrap_or(0.0)),
                    },
                ),
                vertical: (
                    match css("mso-position-vertical-relative").as_deref() {
                        Some("page") => Relative::Page,
                        Some("margin") => Relative::Margin,
                        _ => Relative::Paragraph,
                    },
                    match css("mso-position-vertical").as_deref() {
                        Some("center") => Position::Center,
                        Some("bottom") => Position::End,
                        Some("top") => Position::Start,
                        _ => Position::Offset(length("margin-top").unwrap_or(0.0)),
                    },
                ),
                wrap: Wrap::None,
                behind: css("z-index").is_some_and(|z| z.starts_with('-')),
                distance: [0.0; 4],
            }),
            shapes: vec![Shape {
                x: 0.0,
                y: 0.0,
                width,
                height,
                rotation: 0.0,
                flip: (false, false),
                kind,
                fill: (!is_picture && !is_off("filled"))
                    .then(|| hex("fillcolor").unwrap_or(Color::WHITE)),
                line: (!is_picture && !is_off("stroked"))
                    .then(|| (hex("strokecolor").unwrap_or(Color::BLACK), 0.75)),
                text,
                insets: [3.6, 7.2, 3.6, 7.2],
                text_align: CellAlign::Top,
            }],
        })
    }
}

/// A table goes by the id of the first paragraph directly in it.
pub fn table_id(xml: &Xml, ids: &Ids, table: NodeId) -> String {
    let first = xml
        .descendants(table)
        .into_iter()
        .find(|n| xml.is(*n, "p") && xml.ancestors(*n).find(|a| xml.is(*a, "tbl")) == Some(table));
    first
        .and_then(|p| ids.get(p))
        .map_or_else(String::new, |id| format!("t{id}"))
}

/// The branch of an `mc:AlternateContent` this module understands.
fn pick_branch(xml: &Xml, node: NodeId) -> Option<NodeId> {
    let supported = |n: &NodeId| {
        xml.attr(*n, "Requires").is_some_and(|r| {
            r.split_whitespace()
                .all(|p| matches!(p, "wps" | "wpg" | "w14" | "w15" | "wp14" | "a14"))
        })
    };
    xml.all(node, "mc:Choice")
        .find(supported)
        .or_else(|| xml.child(node, "mc:Fallback"))
        .or_else(|| xml.child(node, "mc:Choice"))
}

type RowNode = (NodeId, Vec<(NodeId, usize)>);

fn collect_rows(xml: &Xml, parent: NodeId, out: &mut Vec<RowNode>, depth: usize) {
    for node in xml.elements(parent) {
        match xml.tag(node) {
            "tr" => {
                let mut cells = Vec::new();
                collect_cells(xml, node, &mut cells, 0);
                out.push((node, cells));
            }
            "sdt" | "sdtContent" | "customXml" if depth < 8 => {
                collect_rows(xml, node, out, depth + 1);
            }
            _ => {}
        }
    }
}

fn collect_cells(xml: &Xml, parent: NodeId, out: &mut Vec<(NodeId, usize)>, depth: usize) {
    for node in xml.elements(parent) {
        match xml.tag(node) {
            "tc" => {
                let span = xml
                    .child(node, "tcPr")
                    .and_then(|t| xml.val(t, "gridSpan"))
                    .and_then(|v| v.parse::<usize>().ok());
                out.push((node, span.unwrap_or(1).clamp(1, 512)));
            }
            "sdt" | "sdtContent" | "customXml" if depth < 8 => {
                collect_cells(xml, node, out, depth + 1);
            }
            _ => {}
        }
    }
}

fn outline(xml: &Xml, props: NodeId, theme: &super::theme::Theme) -> Option<(Color, f32)> {
    let line = xml.child(props, "a:ln")?;
    let color = theme.drawing_color(xml, xml.child(line, "a:solidFill")?)?;
    let width = xml.attr(line, "w").and_then(|w| super::props::emu(&w));
    Some((color, width.unwrap_or(0.75).clamp(0.25, 100.0)))
}

fn drawing_anchor(xml: &Xml, frame: NodeId) -> Anchor {
    let axis = |tag: &str, usual: Relative| {
        let Some(node) = xml.child(frame, tag) else {
            return (usual, Position::Offset(0.0));
        };
        let relative = match xml.attr(node, "relativeFrom").as_deref() {
            Some("page") => Relative::Page,
            Some("margin") => Relative::Margin,
            Some("column" | "character") => Relative::Column,
            Some("paragraph" | "line") => Relative::Paragraph,
            Some("leftMargin" | "insideMargin") => Relative::LeftMargin,
            Some("rightMargin" | "outsideMargin") => Relative::RightMargin,
            Some("topMargin") => Relative::TopMargin,
            Some("bottomMargin") => Relative::BottomMargin,
            _ => usual,
        };
        let position = if let Some(align) = xml.child(node, "wp:align") {
            match &*xml.text(align) {
                "center" => Position::Center,
                "right" | "bottom" | "outside" => Position::End,
                _ => Position::Start,
            }
        } else {
            let offset = xml.child(node, "wp:posOffset");
            Position::Offset(
                offset
                    .and_then(|o| super::props::emu(&xml.text(o)))
                    .unwrap_or(0.0),
            )
        };
        (relative, position)
    };
    let distance = |name: &str| {
        xml.attr(frame, name)
            .and_then(|v| super::props::emu(&v))
            .unwrap_or(0.0)
            .clamp(0.0, 500.0)
    };
    let wrap = xml
        .elements(frame)
        .find_map(|n| match xml.tag(n) {
            "wp:wrapNone" => Some(Wrap::None),
            "wp:wrapSquare" | "wp:wrapTight" | "wp:wrapThrough" => Some(Wrap::Square),
            "wp:wrapTopAndBottom" => Some(Wrap::TopAndBottom),
            _ => None,
        })
        .unwrap_or(Wrap::None);
    Anchor {
        horizontal: axis("wp:positionH", Relative::Column),
        vertical: axis("wp:positionV", Relative::Paragraph),
        wrap,
        behind: xml
            .attr(frame, "behindDoc")
            .is_some_and(|v| super::props::on(Some(&v))),
        distance: [
            distance("distT"),
            distance("distL"),
            distance("distB"),
            distance("distR"),
        ],
    }
}

fn table_anchor(xml: &Xml, node: NodeId) -> Anchor {
    let points = |name: &str| xml.attr(node, name).and_then(|v| twips(&v));
    let position = |offset: &str, align: &str| match xml.attr(node, align).as_deref() {
        Some("center") => Position::Center,
        Some("right" | "bottom" | "outside") => Position::End,
        Some(_) => Position::Start,
        None => Position::Offset(points(offset).unwrap_or(0.0)),
    };
    let relative = |name: &str, usual: Relative| match xml.attr(node, name).as_deref() {
        Some("page") => Relative::Page,
        Some("margin") => Relative::Margin,
        Some("text") => usual,
        _ => usual,
    };
    Anchor {
        horizontal: (
            relative("horzAnchor", Relative::Column),
            position("tblpX", "tblpXSpec"),
        ),
        vertical: (
            relative("vertAnchor", Relative::Paragraph),
            position("tblpY", "tblpYSpec"),
        ),
        wrap: Wrap::Square,
        behind: false,
        distance: [
            points("topFromText").unwrap_or(0.0),
            points("leftFromText").unwrap_or(0.0),
            points("bottomFromText").unwrap_or(0.0),
            points("rightFromText").unwrap_or(0.0),
        ],
    }
}

/// An equation as text, with fractions, powers, and roots written on one line.
fn math_text(xml: &Xml, node: NodeId, depth: usize) -> String {
    if depth > 40 {
        return String::new();
    }
    let inner = |tag: &str| {
        xml.child(node, tag)
            .map(|n| math_text(xml, n, depth + 1))
            .unwrap_or_default()
    };
    let grouped = |text: String| {
        if text.chars().count() > 1 {
            format!("({text})")
        } else {
            text
        }
    };
    match xml.tag(node) {
        "m:t" => xml.text(node).into_owned(),
        "m:f" => format!("{}/{}", grouped(inner("m:num")), grouped(inner("m:den"))),
        "m:sSup" => format!("{}^{}", inner("m:e"), grouped(inner("m:sup"))),
        "m:sSub" => format!("{}_{}", inner("m:e"), grouped(inner("m:sub"))),
        "m:sSubSup" => format!(
            "{}_{}^{}",
            inner("m:e"),
            grouped(inner("m:sub")),
            grouped(inner("m:sup"))
        ),
        "m:rad" => format!("{}\u{221a}{}", inner("m:deg"), grouped(inner("m:e"))),
        "m:d" => {
            let parts: Vec<String> = xml
                .all(node, "m:e")
                .map(|n| math_text(xml, n, depth + 1))
                .collect();
            format!("({})", parts.join(", "))
        }
        "m:nary" => {
            let symbol = xml
                .path(node, &["m:naryPr", "m:chr"])
                .and_then(|c| xml.attr(c, "val"))
                .map_or_else(|| "\u{222b}".into(), |v| v.into_owned());
            let bound = |mark: &str, text: String| {
                if text.is_empty() {
                    text
                } else {
                    format!("{mark}{}", grouped(text))
                }
            };
            format!(
                "{symbol}{}{} {}",
                bound("_", inner("m:sub")),
                bound("^", inner("m:sup")),
                inner("m:e")
            )
        }
        _ => xml
            .elements(node)
            .map(|n| math_text(xml, n, depth + 1))
            .collect(),
    }
}
