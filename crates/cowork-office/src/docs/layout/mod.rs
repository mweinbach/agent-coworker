//! Breaks a document into pages and draws them.
//!
//! Text flows through columns and pages one paragraph or table row at a time. Table cells, notes,
//! headers, and text boxes are laid out first as a list of [`Strip`]s, which are lines or rows that
//! stay whole, and then painted wherever there is room.

mod draw;
mod flow;
mod table;
mod text;

use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;

use crate::render::fonts::FontBook;
use crate::render::image::ImageData;
use crate::render::text::{Line, LineHeight, ParagraphLayout};
use crate::render::{
    Color, LaidOut, LaidOutPage, Op, Page, PageSelection, Path, Rect, Stroke, Transform,
};

use self::table::LaidTable;
pub use self::text::Cache;
use self::text::{Context, LaidLabel, OffsetMap};
use super::content::{Block, Para, PieceKind};
use super::document::{Docx, Section, Which};
use super::numbering::format_number;
use super::props::{Border, BorderStyle};

/// Longest document that is laid out.
const MAX_PAGES: usize = 20_000;
/// "Auto" space around a paragraph from a web page.
const AUTO_SPACE: f32 = 14.0;

#[derive(Debug, Clone, Copy)]
pub struct Options {
    pub pages: PageSelection,
    /// Draws tracked insertions and deletions instead of the final text.
    pub show_changes: bool,
    /// Collects where every character is, for editing.
    pub places: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            pages: PageSelection::ALL,
            show_changes: false,
            places: false,
        }
    }
}

/// One line of a paragraph on a page.
#[derive(Debug, Clone)]
pub struct TextLine {
    pub block: String,
    /// Byte range in the paragraph's text.
    pub start: usize,
    pub end: usize,
    pub rect: Rect,
    pub baseline: f32,
    /// Offsets a caret can be at, with their x position on the page.
    pub carets: Vec<(usize, f32)>,
    /// Whether this is the paragraph's last line.
    pub last: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum BoxKind {
    /// A picture or drawing: its number within the paragraph.
    Object(usize),
    /// A table cell: row and position in the row.
    Cell(usize, usize),
}

/// A picture or table cell on a page.
#[derive(Debug, Clone)]
pub struct PlacedBox {
    pub block: String,
    pub kind: BoxKind,
    pub rect: Rect,
}

#[derive(Debug, Clone)]
pub struct PlacedPage {
    pub index: usize,
    /// The page number as printed.
    pub number: String,
    pub page: Page,
    pub lines: Vec<TextLine>,
    pub boxes: Vec<PlacedBox>,
}

#[derive(Debug, Clone, Default)]
pub struct Placed {
    pub pages: Vec<PlacedPage>,
    pub total: usize,
    pub notes: Vec<String>,
    /// The page each paragraph starts on, counted from zero.
    pub starts: HashMap<String, usize>,
    /// Printed page numbers of all pages.
    pub numbers: Vec<String>,
}

impl Placed {
    pub fn into_laid_out(self) -> LaidOut {
        LaidOut {
            pages: self
                .pages
                .into_iter()
                .map(|p| LaidOutPage {
                    index: p.index,
                    label: format!("Page {}", p.index + 1),
                    page: p.page,
                })
                .collect(),
            total: self.total,
            notes: self.notes,
        }
    }
}

/// One line of a paragraph, laid out with the paragraph or on its own beside a picture.
#[derive(Debug, Clone)]
struct LineBox {
    layout: Arc<ParagraphLayout>,
    index: usize,
    /// Where the layout's text starts in the paragraph's shown text.
    offset: usize,
    /// Moves the line right of a picture.
    dx: f32,
    /// Room above the line to get past a picture.
    gap: f32,
    height: f32,
    /// Extra room below the text from line spacing over 1. It can hang over the bottom of a page.
    lead: f32,
    break_after: Option<char>,
    notes: Vec<String>,
}

#[derive(Debug, Clone)]
struct LaidPara {
    para: Arc<Para>,
    lines: Vec<LineBox>,
    label: Option<LaidLabel>,
    map: OffsetMap,
    /// Width of the column the paragraph is in.
    width: f32,
    /// Room for borders and the space inside them.
    top: f32,
    bottom: f32,
    before: f32,
    after: f32,
    /// Shares its box with the paragraph before it.
    joined: bool,
}

impl LaidPara {
    fn height(&self) -> f32 {
        self.top + self.bottom + self.lines.iter().map(|l| l.gap + l.height).sum::<f32>()
    }
}

#[derive(Debug, Clone)]
enum StripItem {
    Line(Arc<LaidPara>, usize),
    Row(Arc<LaidTable>, usize),
}

/// A line or table row that stays in one piece.
#[derive(Debug, Clone)]
struct Strip {
    gap: f32,
    height: f32,
    item: StripItem,
}

#[derive(Debug, Clone, Default)]
struct Strips {
    list: Vec<Strip>,
    height: f32,
    /// Footnotes referred to in the strips.
    notes: Vec<String>,
}

/// What the spacing and borders of the next paragraph depend on.
#[derive(Debug, Clone, Default)]
struct Before {
    after: f32,
    para: Option<Arc<Para>>,
}

#[derive(Debug, Clone, Copy)]
struct Float {
    /// The area text stays out of.
    rect: Rect,
    /// No text beside it either.
    full: bool,
}

#[derive(Debug, Default)]
struct Sheet {
    section: usize,
    number: i64,
    which: Option<Which>,
    under: Vec<Op>,
    behind: Vec<Op>,
    main: Vec<Op>,
    front: Vec<Op>,
    lines: Vec<TextLine>,
    boxes: Vec<PlacedBox>,
    floats: Vec<Float>,
    notes: Vec<Strip>,
    notes_height: f32,
    /// Bottom of the lowest text, for pages with centered text.
    used: f32,
    /// Lines between columns: x, top, and bottom.
    rules: Vec<(f32, f32, f32)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Layer {
    Under,
    Behind,
    Main,
    Front,
}

struct Engine<'a> {
    docx: &'a Docx,
    book: &'a FontBook,
    cache: &'a mut Cache,
    options: Options,
    sections: Vec<Section>,
    sheets: Vec<Sheet>,
    /// The page being drawn on.
    on: usize,
    layer: Layer,
    footnotes: HashMap<String, Vec<Block>>,
    endnotes: HashMap<String, Vec<Block>>,
    laid_notes: HashMap<String, Arc<Strips>>,
    /// Marks for footnotes (true) and endnotes (false) by id.
    numbers: HashMap<(bool, String), String>,
    images: HashMap<String, Option<Arc<ImageData>>>,
    messages: BTreeSet<String>,
    starts: HashMap<String, usize>,
    nesting: usize,
}

/// Lays out the document. `cache` makes repeated layouts of a document being edited fast.
pub fn lay_out(docx: &Docx, options: Options, cache: &mut Cache) -> Result<Placed, String> {
    cache.start_pass();
    let blocks = docx.body_blocks();
    let mut engine = Engine {
        docx,
        book: FontBook::shared(),
        cache,
        options,
        sections: docx.sections(),
        sheets: Vec::new(),
        on: 0,
        layer: Layer::Main,
        footnotes: docx.notes("footnotes"),
        endnotes: docx.notes("endnotes"),
        laid_notes: HashMap::new(),
        numbers: HashMap::new(),
        images: HashMap::new(),
        messages: BTreeSet::new(),
        starts: HashMap::new(),
        nesting: 0,
    };
    let endnotes = engine.number_notes(&blocks);
    engine.flow(&blocks, &endnotes)?;
    engine.finish()
}

/// Every paragraph in reading order, including those in tables.
pub fn each_para(blocks: &[Block], visit: &mut impl FnMut(&Arc<Para>)) {
    for block in blocks {
        match block {
            Block::Para(p) => visit(p),
            Block::Table(t) => {
                for cell in t.rows.iter().flat_map(|r| &r.cells) {
                    each_para(&cell.blocks, visit);
                }
            }
        }
    }
}

fn same_borders(a: &Para, b: &Para) -> bool {
    let sides = |p: &Para| {
        (
            p.props.top,
            p.props.bottom,
            p.props.left_border,
            p.props.right_border,
            p.props.between,
        )
    };
    let edges = |p: &Para| (p.props.left, p.props.right);
    sides(a) == sides(b) && edges(a) == edges(b)
}

fn border_room(border: Option<Border>) -> f32 {
    border
        .filter(Border::visible)
        .map_or(0.0, |b| b.width + b.space)
}

impl Engine<'_> {
    /// Gives notes their numbers in reading order, and returns the endnotes used.
    fn number_notes(&mut self, blocks: &[Block]) -> Vec<String> {
        let mut footnotes = 0;
        let mut endnotes = Vec::new();
        let numbers = &mut self.numbers;
        each_para(blocks, &mut |p| {
            for piece in &p.pieces {
                match &piece.kind {
                    PieceKind::Footnote(id) => {
                        footnotes += 1;
                        numbers.insert((true, id.clone()), footnotes.to_string());
                    }
                    PieceKind::Endnote(id) => {
                        endnotes.push(id.clone());
                        let mark = format_number(endnotes.len() as i64, "lowerRoman");
                        numbers.insert((false, id.clone()), mark);
                    }
                    _ => {}
                }
            }
        });
        endnotes
    }

    fn note(&mut self, message: impl Into<String>) {
        self.messages.insert(message.into());
    }

    // --- Laying out blocks without a page ---------------------------------------------------

    /// Lays out a paragraph at one width.
    fn lay_para(&mut self, para: &Arc<Para>, width: f32, context: &Context) -> LaidPara {
        let mut shown = text::show(para, context, &self.numbers);
        let options = text::options(para, width, self.docx.formats.settings.default_tab);
        let background = para.props.fill.flatten().or(context.background);
        let label = para.label.as_ref().map(|label| {
            text::add_label(
                self.book, self.cache, label, &options, background, &mut shown,
            )
        });
        let mut layout = self.cache.paragraph(self.book, &shown.runs, &options);
        // A tab stop past the margin, common in page headers, takes the text there when it stays on
        // one line.
        let edge = width - options.indent_right;
        let far = options.tabs.iter().map(|t| t.position).fold(0.0, f32::max);
        if far > edge && para.text.contains('\t') {
            let mut wide = options.clone();
            wide.width = far + options.indent_right + 0.5;
            let hard_lines = 1 + shown
                .runs
                .iter()
                .map(|r| r.text.matches('\n').count())
                .sum::<usize>();
            let laid = self.cache.paragraph(self.book, &shown.runs, &wide);
            layout = if laid.lines.len() == hard_lines {
                laid
            } else {
                for tab in &mut wide.tabs {
                    tab.position = tab.position.min(edge);
                }
                wide.width = options.width;
                self.cache.paragraph(self.book, &shown.runs, &wide)
            };
        }
        let mut lines = line_boxes(&layout, 0, 0.0, options.line_height);
        // The paragraph mark stays on the page when a break is the last thing in the paragraph.
        if shown.ends_with_break && lines.len() > 1 {
            lines.pop();
        }
        for (at, kind) in &shown.breaks {
            if let Some(line) = lines
                .iter_mut()
                .find(|l| l.offset + l.layout.lines[l.index].range.end + 1 == *at)
            {
                line.break_after = Some(*kind);
            }
        }
        for (at, id) in shown.notes {
            let line = lines
                .iter_mut()
                .rev()
                .find(|l| l.offset + l.layout.lines[l.index].range.start <= at);
            if let Some(line) = line {
                line.notes.push(id);
            }
        }
        let p = &para.props;
        let space = |points: Option<f32>, auto: Option<bool>| {
            if auto == Some(true) {
                AUTO_SPACE
            } else {
                points.unwrap_or(0.0).max(0.0)
            }
        };
        LaidPara {
            lines,
            label,
            map: shown.map,
            width,
            top: border_room(p.top),
            bottom: border_room(p.bottom),
            before: space(p.before, p.before_auto),
            after: space(p.after, p.after_auto),
            joined: false,
            para: para.clone(),
        }
    }

    /// The space above a paragraph, given what is before it.
    fn space_between(&self, before: &Before, laid: &LaidPara) -> f32 {
        let same_style = before
            .para
            .as_ref()
            .is_some_and(|p| p.props.style == laid.para.props.style);
        let mut after = before.after;
        let mut above = laid.before;
        if same_style {
            if laid.para.props.contextual == Some(true) {
                above = 0.0;
            }
            if before
                .para
                .as_ref()
                .is_some_and(|p| p.props.contextual == Some(true))
            {
                after = 0.0;
            }
        }
        if self.docx.formats.settings.add_spacing {
            after + above
        } else {
            after.max(above)
        }
    }

    /// Joins the borders of paragraphs that share them. The space between them is then inside the
    /// box, so it moves from `gap` into the paragraph.
    fn join_borders(before: &Before, laid: &mut LaidPara, gap: &mut f32) {
        let has_box = |p: &Para| p.props.top.is_some() || p.props.left_border.is_some();
        if before
            .para
            .as_ref()
            .is_some_and(|p| has_box(p) && same_borders(p, &laid.para))
        {
            laid.joined = true;
            laid.top = border_room(laid.para.props.between) + std::mem::take(gap);
        }
    }

    fn lay_blocks(&mut self, blocks: &[Block], width: f32, context: &Context) -> Strips {
        let mut out = Strips::default();
        let mut before = Before::default();
        for (index, block) in blocks.iter().enumerate() {
            match block {
                Block::Para(para) => {
                    let mut laid = self.lay_para(para, width, context);
                    if index == 0 && para.props.before_auto == Some(true) {
                        laid.before = 0.0;
                    }
                    if index + 1 == blocks.len() && para.props.after_auto == Some(true) {
                        laid.after = 0.0;
                    }
                    let mut gap = self.space_between(&before, &laid);
                    Self::join_borders(&before, &mut laid, &mut gap);
                    let next = blocks.get(index + 1);
                    if let Some(Block::Para(next)) = next
                        && para.props.bottom.is_some()
                        && same_borders(para, next)
                    {
                        laid.bottom = 0.0;
                    }
                    before = Before {
                        after: laid.after,
                        para: Some(para.clone()),
                    };
                    let laid = Arc::new(laid);
                    let count = laid.lines.len();
                    for (i, line) in laid.lines.iter().enumerate() {
                        let mut height = line.height + line.gap;
                        if i == 0 {
                            height += laid.top;
                        }
                        if i + 1 == count {
                            height += laid.bottom;
                        }
                        out.notes.extend(line.notes.iter().cloned());
                        out.height += gap + height;
                        out.list.push(Strip {
                            gap: std::mem::take(&mut gap),
                            height,
                            item: StripItem::Line(laid.clone(), i),
                        });
                    }
                }
                Block::Table(table) => {
                    if self.nesting >= 12 {
                        self.note("Tables nested more than 12 deep are not drawn.");
                        continue;
                    }
                    self.nesting += 1;
                    let laid = Arc::new(self.lay_table(table, width, context));
                    self.nesting -= 1;
                    let mut gap = before.after;
                    before = Before::default();
                    for row in 0..laid.rows.len() {
                        out.notes.extend(laid.rows[row].notes.iter().cloned());
                        let height = laid.rows[row].height;
                        out.height += gap + height;
                        out.list.push(Strip {
                            gap: std::mem::take(&mut gap),
                            height,
                            item: StripItem::Row(laid.clone(), row),
                        });
                    }
                }
            }
        }
        out.height += before.after;
        out
    }

    // --- Painting ---------------------------------------------------------------------------

    fn wanted(&self, sheet: usize) -> bool {
        self.options.pages.contains(sheet)
    }

    fn sheet(&mut self) -> &mut Sheet {
        let on = self.on;
        &mut self.sheets[on]
    }

    fn ops(&mut self) -> &mut Vec<Op> {
        let layer = self.layer;
        let sheet = self.sheet();
        match layer {
            Layer::Under => &mut sheet.under,
            Layer::Behind => &mut sheet.behind,
            Layer::Main => &mut sheet.main,
            Layer::Front => &mut sheet.front,
        }
    }

    /// Runs `paint` and puts what it draws in a group.
    fn grouped(&mut self, transform: Transform, clip: Option<Path>, paint: impl FnOnce(&mut Self)) {
        let outer = std::mem::take(self.ops());
        paint(self);
        let ops = std::mem::replace(self.ops(), outer);
        if !ops.is_empty() {
            self.ops().push(Op::Group {
                transform,
                clip,
                opacity: 1.0,
                ops,
            });
        }
    }

    fn paint_strips(&mut self, strips: &[Strip], x: f32, y: f32, context: &Context) {
        let mut y = y;
        let mut i = 0;
        while i < strips.len() {
            y += strips[i].gap;
            let from = i;
            let mut height = 0.0;
            match &strips[i].item {
                StripItem::Line(para, first) => {
                    while i < strips.len()
                        && matches!(&strips[i].item, StripItem::Line(p, _) if Arc::ptr_eq(p, para))
                    {
                        height += strips[i].height;
                        i += 1;
                    }
                    self.paint_para(para, *first..*first + (i - from), x, y, context);
                }
                StripItem::Row(table, first) => {
                    while i < strips.len()
                        && matches!(&strips[i].item, StripItem::Row(t, _) if Arc::ptr_eq(t, table))
                    {
                        height += strips[i].height;
                        i += 1;
                    }
                    let parts = table.whole_rows(*first..*first + (i - from));
                    self.paint_rows(table, &parts, x + table.x, y, context);
                }
            }
            y += height;
        }
    }

    /// Paints some lines of a paragraph whose column starts at `x`. Returns the height used.
    fn paint_para(
        &mut self,
        laid: &LaidPara,
        lines: std::ops::Range<usize>,
        x: f32,
        y: f32,
        context: &Context,
    ) -> f32 {
        let first = lines.start == 0;
        let last = lines.end == laid.lines.len();
        let top = if first { laid.top } else { 0.0 };
        let bottom = if last { laid.bottom } else { 0.0 };
        let height = top
            + bottom
            + laid.lines[lines.clone()]
                .iter()
                .map(|l| l.gap + l.height)
                .sum::<f32>();
        if first {
            let on = self.on;
            self.starts.entry(laid.para.id.clone()).or_insert(on);
        }
        if !self.wanted(self.on) {
            return height;
        }
        let props = &laid.para.props;
        let indents = text::indents(&laid.para);
        let left = x + indents.left + indents.first.min(0.0) - border_room(props.left_border);
        let right = x + laid.width - indents.right + border_room(props.right_border);
        if let Some(color) = props.fill.flatten() {
            let area = Rect::new(left, y, (right - left).max(0.0), height);
            self.ops().extend(Op::fill_rect(area, color));
        }
        let inset = |b: Option<Border>| b.map_or(0.0, |b| b.width / 2.0);
        if first && laid.top > 0.0 {
            let edge = if laid.joined {
                props.between
            } else {
                props.top
            };
            self.paint_border(edge, (left, y + inset(edge)), (right, y + inset(edge)));
        }
        if last && laid.bottom > 0.0 {
            let at = y + height - inset(props.bottom);
            self.paint_border(props.bottom, (left, at), (right, at));
        }
        let at = left + inset(props.left_border);
        self.paint_border(props.left_border, (at, y), (at, y + height));
        let at = right - inset(props.right_border);
        self.paint_border(props.right_border, (at, y), (at, y + height));

        let mut at = y + top;
        for index in lines.clone() {
            let line = &laid.lines[index];
            at += line.gap;
            // The text sits at the top of its line, with the extra spacing below.
            let text_top = at - line.lead;
            let x = x + line.dx;
            let inner = &line.layout.lines[line.index];
            if index == 0
                && let Some(label) = &laid.label
                && let Some(own) = label.layout.lines.first()
            {
                let down = (inner.baseline - inner.top) - (own.baseline - own.top);
                let label = label.clone();
                label.layout.draw(x + label.x, text_top + down, self.ops());
            }
            line.layout
                .draw_lines(line.index..line.index + 1, x, text_top, self.ops());
            for placed in &inner.objects {
                let piece = laid.para.pieces.get(placed.object.id);
                if let Some(PieceKind::Object(object)) = piece.map(|p| &p.kind) {
                    let rect = Rect::new(
                        x + placed.rect.x,
                        text_top + placed.rect.y - inner.top,
                        placed.rect.w,
                        placed.rect.h,
                    );
                    let object = object.clone();
                    self.paint_object(&laid.para, placed.object.id, &object, rect, context);
                }
            }
            if self.options.places {
                self.place_line(laid, index, x, at);
            }
            at += line.height;
        }
        height
    }

    /// Records where a line's characters are.
    fn place_line(&mut self, laid: &LaidPara, index: usize, x: f32, y: f32) {
        let line = &laid.lines[index];
        let inner = &line.layout.lines[line.index];
        let mut carets: Vec<(usize, f32)> = Vec::new();
        let mut add = |at: usize, x: f32| {
            if carets.last().is_none_or(|c| c.0 != at) {
                carets.push((at, x));
            } else if let Some(last) = carets.last_mut() {
                // A label or removed text has no characters of its own; the caret goes after it.
                last.1 = x;
            }
        };
        let source = |at: usize| laid.map.source(line.offset + at);
        for c in &inner.clusters {
            let (start, end) = if c.right_to_left {
                (c.x + c.width, c.x)
            } else {
                (c.x, c.x + c.width)
            };
            // A ligature is one cluster with several characters.
            let (from, to) = (source(c.range.start), source(c.range.end));
            let shown = laid.para.text.get(from..to).unwrap_or_default();
            let count = shown.chars().count().max(1) as f32;
            for (i, (at, _)) in shown.char_indices().enumerate() {
                add(from + at, x + start + (end - start) * i as f32 / count);
            }
            add(to, x + end);
        }
        let start = source(inner.range.start);
        let end = source(inner.range.end);
        if carets.is_empty() {
            carets.push((start, x + inner.x));
        }
        let rect = Rect::new(x + inner.x, y, inner.width, line.height);
        let baseline = y + inner.baseline - inner.top - line.lead;
        let last = index + 1 == laid.lines.len();
        let block = laid.para.id.clone();
        self.sheet().lines.push(TextLine {
            block,
            start,
            end,
            rect,
            baseline,
            carets,
            last,
        });
    }

    fn paint_border(&mut self, border: Option<Border>, from: (f32, f32), to: (f32, f32)) {
        let Some(border) = border.filter(Border::visible) else {
            return;
        };
        let mut stroke = Stroke::solid(border.color, border.width);
        match border.style {
            BorderStyle::Dotted => stroke.dash = vec![border.width, border.width],
            BorderStyle::Dashed => stroke.dash = vec![border.width * 4.0, border.width * 2.0],
            BorderStyle::Double => {
                stroke.width = (border.width * 0.6).max(0.35);
                let gap = border.width.max(0.75);
                let (dx, dy) = if from.1 == to.1 {
                    (0.0, gap)
                } else {
                    (gap, 0.0)
                };
                self.ops().extend(Op::line(
                    (from.0 + dx, from.1 + dy),
                    (to.0 + dx, to.1 + dy),
                    stroke.clone(),
                ));
                self.ops().extend(Op::line(
                    (from.0 - dx, from.1 - dy),
                    (to.0 - dx, to.1 - dy),
                    stroke,
                ));
                return;
            }
            _ => {}
        }
        self.ops().extend(Op::line(from, to, stroke));
    }

    // --- Headers, footers, and the finished pages -------------------------------------------

    fn which(&self, section: usize, number: i64, first: bool) -> Which {
        if first && self.sections[section].title_page {
            Which::First
        } else if self.docx.formats.settings.even_and_odd && number % 2 == 0 {
            Which::Even
        } else {
            Which::Default
        }
    }

    fn margin_text(
        &mut self,
        section: usize,
        which: Which,
        header: bool,
        page: Option<(String, String)>,
    ) -> Strips {
        let s = &self.sections[section];
        let list = if header { &s.headers } else { &s.footers };
        let Some(part) = list.get(&which) else {
            return Strips::default();
        };
        let blocks = self.docx.part_blocks(part);
        let width = s.width - s.margins[1] - s.margins[3];
        let context = Context {
            page: page.or(Some(("1".into(), "1".into()))),
            show_changes: self.options.show_changes,
            ..Context::default()
        };
        self.lay_blocks(&blocks, width, &context)
    }

    fn finish(mut self) -> Result<Placed, String> {
        let total = self.sheets.len();
        let numbers: Vec<String> = self
            .sheets
            .iter()
            .map(|s| format_number(s.number, &self.sections[s.section].number_format))
            .collect();
        let mut pages = Vec::new();
        for (index, number) in numbers.iter().enumerate() {
            if !self.wanted(index) {
                continue;
            }
            self.on = index;
            let section_index = self.sheets[index].section;
            let section = self.sections[section_index].clone();
            let page = Some((number.clone(), total.to_string()));
            if let Some(which) = self.sheets[index].which {
                self.layer = Layer::Under;
                let left = section.margins[1];
                let context = Context {
                    page: page.clone(),
                    show_changes: self.options.show_changes,
                    ..Context::default()
                };
                let header = self.margin_text(section_index, which, true, page.clone());
                self.paint_strips(&header.list, left, section.header_distance, &context);
                let footer = self.margin_text(section_index, which, false, page);
                let top = section.height - section.footer_distance - footer.height;
                self.paint_strips(&footer.list, left, top, &context);
            }
            self.layer = Layer::Main;
            self.paint_notes(&section);
            self.paint_page_frame(&section);
            let sheet = std::mem::take(&mut self.sheets[index]);
            let mut page = Page::new(section.width, section.height);
            page.ops = sheet.under;
            page.ops.extend(sheet.behind);
            page.ops.extend(sheet.main);
            page.ops.extend(sheet.front);
            pages.push(PlacedPage {
                index,
                number: number.clone(),
                page,
                lines: sheet.lines,
                boxes: sheet.boxes,
            });
        }
        Ok(Placed {
            pages,
            total,
            notes: self.messages.into_iter().collect(),
            starts: self.starts,
            numbers,
        })
    }

    fn paint_notes(&mut self, section: &Section) {
        let strips = std::mem::take(&mut self.sheet().notes);
        if strips.is_empty() {
            return;
        }
        let left = section.margins[1];
        let top = section.height - section.margins[2] - self.sheet().notes_height;
        let width = section.width - left - section.margins[3];
        let rule = Op::line(
            (left, top + flow::NOTE_RULE / 2.0),
            (left + width.min(144.0), top + flow::NOTE_RULE / 2.0),
            Stroke::solid(Color::BLACK, 0.5),
        );
        self.ops().extend(rule);
        self.paint_strips(&strips, left, top + flow::NOTE_RULE, &Context::default());
    }

    fn paint_page_frame(&mut self, section: &Section) {
        for (x, top, bottom) in std::mem::take(&mut self.sheet().rules) {
            let line = Op::line((x, top), (x, bottom), Stroke::solid(Color::BLACK, 0.5));
            self.ops().extend(line);
        }
        let [top, left, bottom, right] = section.borders;
        let space = |b: Option<Border>| b.map_or(0.0, |b| b.space + b.width / 2.0);
        let (x0, y0, x1, y1) = if section.borders_from_text {
            (
                section.margins[1] - space(left),
                section.margins[0] - space(top),
                section.width - section.margins[3] + space(right),
                section.height - section.margins[2] + space(bottom),
            )
        } else {
            (
                space(left),
                space(top),
                section.width - space(right),
                section.height - space(bottom),
            )
        };
        self.paint_border(top, (x0, y0), (x1, y0));
        self.paint_border(bottom, (x0, y1), (x1, y1));
        self.paint_border(left, (x0, y0), (x0, y1));
        self.paint_border(right, (x1, y0), (x1, y1));
        if section.vertical_center && self.sheet().floats.is_empty() {
            let used = self.sheet().used;
            let room = section.height - section.margins[2] - used;
            if room > 1.0 {
                let shift = room / 2.0;
                let sheet = self.sheet();
                let ops = std::mem::take(&mut sheet.main);
                sheet.main.push(Op::Group {
                    transform: Transform::from_translate(0.0, shift),
                    clip: None,
                    opacity: 1.0,
                    ops,
                });
                for line in &mut sheet.lines {
                    line.rect.y += shift;
                    line.baseline += shift;
                }
                for item in &mut sheet.boxes {
                    item.rect.y += shift;
                }
            }
        }
    }
}

fn line_boxes(
    layout: &Arc<ParagraphLayout>,
    offset: usize,
    dx: f32,
    spacing: LineHeight,
) -> Vec<LineBox> {
    let lead = |line: &Line| match spacing {
        LineHeight::Multiple(m) if m > 1.0 => {
            let natural = line.height / m;
            let tallest = line.objects.iter().map(|o| o.rect.h).fold(0.0, f32::max);
            if tallest > natural * 0.75 {
                (line.baseline - line.top - tallest).max(0.0)
            } else {
                line.height - natural
            }
        }
        _ => 0.0,
    };
    layout
        .lines
        .iter()
        .enumerate()
        .map(|(index, line)| LineBox {
            lead: lead(line),
            layout: layout.clone(),
            index,
            offset,
            dx,
            gap: 0.0,
            height: line.height,
            break_after: None,
            notes: Vec::new(),
        })
        .collect()
}
