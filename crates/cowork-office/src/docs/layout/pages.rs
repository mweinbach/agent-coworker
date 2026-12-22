//! The pages of a document, which are painted when someone looks at them.

use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use crate::render::fonts::FontBook;
use crate::render::{Color, Op, Page, PageSelection, Rect, Stroke, Transform};

use super::super::content::Para;
use super::super::document::{Content, Docx, Notes, Section};
use super::super::numbering::format_number;
use super::super::props::Border;
use super::text::Context;
use super::{
    Cache, Canvas, Engine, Halt, Item, LaidPara, Layer, Limits, Marks, Options, Placed, PlacedPage,
    Sheet, StripItem, What, flow,
};

/// Painted pages that are kept, which is more than fit on a screen.
const MAX_PAINTED: usize = 48;

/// What painting a page needs besides the page.
#[derive(Debug)]
pub struct Source {
    docx: Docx,
    options: Options,
    sections: Arc<Vec<Section>>,
    numbers: Arc<Marks>,
    cache: Arc<Cache>,
}

/// A page and what it was made from. Pages from an earlier layout can stand in for those that are
/// not laid out yet.
#[derive(Debug, Clone)]
struct Ready {
    sheet: Arc<Sheet>,
    source: Arc<Source>,
}

#[derive(Debug, Default)]
pub struct Pages {
    list: Vec<Ready>,
    /// First and last page of each block of the body.
    spans: Vec<(u32, u32)>,
    /// How many pages and blocks are laid out. The rest is as it was before.
    done: (usize, usize),
    is_complete: bool,
    /// Height of all pages above each page, and the largest width.
    tops: Vec<f32>,
    widest: f32,
    painted: Mutex<Vec<Arc<PlacedPage>>>,
    /// What could not be drawn, as far as is known.
    notes: Mutex<BTreeSet<String>>,
}

fn lock<T>(kept: &Mutex<T>) -> MutexGuard<'_, T> {
    kept.lock().unwrap_or_else(PoisonError::into_inner)
}

impl<'a> Engine<'a> {
    fn new(source: &'a Source, content: Option<&Content>, limits: Limits<'a>) -> Self {
        let notes =
            |of: fn(&Content) -> &Arc<Notes>| content.map(|c| of(c).clone()).unwrap_or_default();
        Self {
            docx: &source.docx,
            book: FontBook::shared(),
            cache: &source.cache,
            options: source.options,
            limits,
            sections: source.sections.clone(),
            sheets: Vec::new(),
            on: 0,
            canvas: Canvas::default(),
            layer: Layer::Main,
            footnotes: notes(|c| &c.footnotes),
            endnotes: notes(|c| &c.endnotes),
            laid_notes: HashMap::new(),
            numbers: source.numbers.clone(),
            margins: HashMap::new(),
            spans: Vec::new(),
            span: None,
            messages: BTreeSet::new(),
            nesting: 0,
        }
    }

    /// Another engine for the same document, for work on another thread.
    pub(super) fn helper(&self) -> Engine<'a> {
        Engine {
            docx: self.docx,
            book: self.book,
            cache: self.cache,
            options: self.options,
            limits: self.limits,
            sections: self.sections.clone(),
            sheets: Vec::new(),
            on: 0,
            canvas: Canvas::default(),
            layer: Layer::Main,
            footnotes: self.footnotes.clone(),
            endnotes: self.endnotes.clone(),
            laid_notes: HashMap::new(),
            numbers: self.numbers.clone(),
            margins: HashMap::new(),
            spans: Vec::new(),
            span: None,
            messages: BTreeSet::new(),
            nesting: 0,
        }
    }

    /// Paints a page with its header, footer, and footnotes.
    fn paint_page(&mut self, sheet: &Sheet, index: usize, total: usize) -> PlacedPage {
        let sections = self.sections.clone();
        let section = &sections[sheet.section];
        let number = format_number(sheet.number, &section.number_format);
        self.canvas = Canvas::default();
        if let Some(which) = sheet.which {
            self.layer = Layer::Under;
            let page = Some((number.clone(), total.to_string()));
            let left = section.margins[1];
            let context = Context {
                page: page.clone(),
                show_changes: self.options.show_changes,
                ..Context::default()
            };
            let header = self.margin_text(sheet.section, which, true, page.clone());
            self.paint_strips(&header.list, left, section.header_distance, &context);
            let footer = self.margin_text(sheet.section, which, false, page);
            let top = section.height - section.footer_distance - footer.height;
            self.paint_strips(&footer.list, left, top, &context);
        }
        self.layer = Layer::Main;
        for item in &sheet.items {
            self.paint_item(item);
        }
        self.paint_notes(sheet, section);
        self.paint_page_frame(sheet, section);
        let canvas = std::mem::take(&mut self.canvas);
        let mut page = Page::new(section.width, section.height);
        page.ops = canvas.under;
        page.ops.extend(canvas.behind);
        page.ops.extend(canvas.main);
        page.ops.extend(canvas.front);
        PlacedPage {
            index,
            number,
            page,
            lines: canvas.lines,
            boxes: canvas.boxes,
        }
    }

    fn paint_item(&mut self, item: &Item) {
        let (x, y, context) = (item.x, item.y, &item.context);
        match &item.what {
            What::Para(laid, lines) => self.paint_para(laid, lines.clone(), x, y, context),
            What::Rows(laid, parts, carried) => {
                self.paint_row_group(laid, parts, x, y, context, &mut carried.clone());
            }
            What::Object(para, piece, size, behind) => {
                let super::PieceKind::Object(object) = &para.pieces[*piece].kind else {
                    return;
                };
                self.layer = if *behind { Layer::Behind } else { Layer::Front };
                let rect = Rect::new(x, y, size.0, size.1);
                self.paint_object(para, *piece, object, rect, context);
                self.layer = Layer::Main;
            }
        }
    }

    fn paint_notes(&mut self, sheet: &Sheet, section: &Section) {
        if sheet.notes.is_empty() {
            return;
        }
        let left = section.margins[1];
        let top = section.height - section.margins[2] - sheet.notes_height;
        let width = section.width - left - section.margins[3];
        let rule = Op::line(
            (left, top + flow::NOTE_RULE / 2.0),
            (left + width.min(144.0), top + flow::NOTE_RULE / 2.0),
            Stroke::solid(Color::BLACK, 0.5),
        );
        self.ops().extend(rule);
        self.paint_strips(
            &sheet.notes,
            left,
            top + flow::NOTE_RULE,
            &Context::default(),
        );
    }

    fn paint_page_frame(&mut self, sheet: &Sheet, section: &Section) {
        for &(x, top, bottom) in &sheet.rules {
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
        if section.vertical_center && sheet.floats.is_empty() {
            let room = section.height - section.margins[2] - sheet.used;
            if room > 1.0 {
                let shift = room / 2.0;
                let canvas = &mut self.canvas;
                let ops = std::mem::take(&mut canvas.main);
                canvas.main.push(Op::Group {
                    transform: Transform::from_translate(0.0, shift),
                    clip: None,
                    opacity: 1.0,
                    ops,
                });
                for line in &mut canvas.lines {
                    line.rect.y += shift;
                    line.baseline += shift;
                }
                for item in &mut canvas.boxes {
                    item.rect.y += shift;
                }
            }
        }
    }
}

/// Every paragraph that begins on a page, in the order it is painted.
fn begins(sheet: &Sheet, visit: &mut impl FnMut(&Arc<Para>)) {
    fn strips<'a>(list: impl Iterator<Item = &'a StripItem>, visit: &mut impl FnMut(&Arc<Para>)) {
        for item in list {
            match item {
                StripItem::Line(laid, 0) => visit(&laid.para),
                StripItem::Line(..) => {}
                StripItem::Row(laid, row) => {
                    let list = laid.strips(&laid.whole_rows(*row..*row + 1), &mut HashMap::new());
                    strips(list.into_iter(), visit);
                }
            }
        }
    }
    for item in &sheet.items {
        match &item.what {
            What::Para(laid, lines) if lines.start == 0 => visit(&laid.para),
            What::Rows(laid, parts, carried) => {
                strips(
                    laid.strips(parts, &mut carried.clone()).into_iter(),
                    &mut *visit,
                );
            }
            _ => {}
        }
    }
    strips(sheet.notes.iter().map(|s| &s.item), visit);
}

impl Pages {
    /// All pages of a document that is laid out once.
    pub fn all(docx: &Docx, options: Options) -> Self {
        let cache = Arc::default();
        Self::lay_out(docx, &docx.content(), options, &cache, Limits::default())
    }

    /// Decides what goes on each page. When `limits` end it early, the pages so far are good.
    pub fn lay_out(
        docx: &Docx,
        content: &Content,
        options: Options,
        cache: &Arc<Cache>,
        limits: Limits<'_>,
    ) -> Self {
        cache.start_pass();
        let mut source = Source {
            docx: docx.clone(),
            options,
            sections: Arc::new(docx.sections()),
            numbers: Arc::default(),
            cache: cache.clone(),
        };
        let mut engine = Engine::new(&source, Some(content), limits);
        let endnotes = engine.number_notes(&content.blocks);
        let flowed = engine.flow(&content.blocks, &endnotes);
        let Engine {
            sheets,
            spans,
            numbers,
            messages,
            ..
        } = engine;
        source.numbers = numbers;
        let source = Arc::new(source);
        let mut new = Self {
            done: (sheets.len(), spans.len()),
            list: sheets
                .into_iter()
                .map(|sheet| Ready {
                    sheet: Arc::new(sheet),
                    source: source.clone(),
                })
                .collect(),
            spans,
            is_complete: !matches!(flowed, Err(Halt::Limit)),
            tops: Vec::new(),
            widest: 1.0,
            painted: Mutex::default(),
            notes: Mutex::new(messages),
        };
        new.measure();
        new
    }

    /// Adds up the heights of the pages.
    fn measure(&mut self) {
        self.tops.clear();
        self.widest = 1.0;
        let mut top = 0.0;
        for index in 0..self.list.len() {
            let (width, height) = self.size(index);
            self.tops.push(top);
            top += height;
            self.widest = self.widest.max(width);
        }
    }

    /// Height of all pages above this one, in points.
    pub fn above(&self, page: usize) -> f32 {
        let last = self.tops.len().saturating_sub(1);
        self.tops.get(page.min(last)).copied().unwrap_or(0.0)
    }

    /// Width of the widest page.
    pub fn widest(&self) -> f32 {
        self.widest
    }

    pub fn len(&self) -> usize {
        self.list.len()
    }

    pub fn is_empty(&self) -> bool {
        self.list.is_empty()
    }

    /// Whether all of the document is laid out.
    pub fn is_complete(&self) -> bool {
        self.is_complete
    }

    /// How many pages are laid out for good.
    pub fn done(&self) -> usize {
        self.done.0
    }

    /// Width and height of a page in points.
    pub fn size(&self, index: usize) -> (f32, f32) {
        self.list.get(index).map_or((0.0, 0.0), |ready| {
            let section = &ready.source.sections[ready.sheet.section];
            (section.width, section.height)
        })
    }

    /// The page, painted now if it was not before.
    pub fn page(&self, index: usize) -> Option<Arc<PlacedPage>> {
        let ready = self.list.get(index)?;
        let mut painted = lock(&self.painted);
        if let Some(at) = painted.iter().position(|p| p.index == index) {
            let page = painted.remove(at);
            painted.push(page.clone());
            return Some(page);
        }
        drop(painted);
        let page = Arc::new(self.paint_one(ready, index));
        painted = lock(&self.painted);
        if painted.len() >= MAX_PAINTED {
            painted.remove(0);
        }
        painted.push(page.clone());
        Some(page)
    }

    fn paint_one(&self, ready: &Ready, index: usize) -> PlacedPage {
        let mut engine = Engine::new(&ready.source, None, Limits::default());
        let page = engine.paint_page(&ready.sheet, index, self.list.len());
        lock(&self.notes).append(&mut engine.messages);
        page
    }

    /// Paints every page to find out what cannot be drawn. The pages of a long document are not
    /// kept, so do this away from the window.
    pub fn check(&self, limits: Limits<'_>) {
        for (index, ready) in self.list.iter().enumerate() {
            if limits.is_over(index) {
                return;
            }
            if self.list.len() <= MAX_PAINTED {
                self.page(index);
            } else if ready.sheet.items.iter().any(Item::has_objects) {
                self.paint_one(ready, index);
            }
        }
    }

    /// Whether [`Pages::check`] is quick and keeps what it paints.
    pub fn is_short(&self) -> bool {
        self.list.len() <= MAX_PAINTED
    }

    /// What could not be drawn on the pages painted so far.
    pub fn notes(&self) -> Vec<String> {
        lock(&self.notes).iter().cloned().collect()
    }

    /// Keeps what is known about pages that are painted again only when someone looks at them.
    pub fn take_notes(&self, before: &Self) {
        let mut before = lock(&before.notes).clone();
        lock(&self.notes).append(&mut before);
    }

    /// First and last page of a block of the body.
    pub fn span(&self, block: usize) -> Option<(usize, usize)> {
        let (first, last) = *self.spans.get(block)?;
        Some((first as usize, last as usize))
    }

    /// Whether a page of the body has text of this paragraph.
    pub fn shows(&self, page: usize, id: &str) -> bool {
        let shows = |laid: &LaidPara| laid.para.id == id;
        self.list.get(page).is_some_and(|ready| {
            ready.sheet.items.iter().any(|item| match &item.what {
                What::Para(laid, _) => shows(laid),
                What::Rows(laid, parts, carried) => {
                    laid.any_para(parts, &mut carried.clone(), &shows)
                }
                What::Object(..) => false,
            })
        })
    }

    /// The page each paragraph starts on, counted from zero.
    pub fn starts(&self) -> HashMap<String, usize> {
        let mut starts = HashMap::new();
        for (index, ready) in self.list.iter().enumerate() {
            begins(&ready.sheet, &mut |para| {
                starts.entry(para.id.clone()).or_insert(index);
            });
        }
        starts
    }

    /// Puts pages from before where this layout has not come yet. They say where the text was, which
    /// is close enough until the rest is laid out.
    pub fn fill_up(&mut self, before: &Self, blocks: usize) {
        if self.is_complete {
            return;
        }
        let (pages, spans) = self.done;
        self.list.extend(before.list.iter().skip(pages).cloned());
        let last = self.list.len().saturating_sub(1) as u32;
        // Blocks count from the end, because what changed is most likely before them.
        let moved = before.spans.len() as isize - blocks as isize;
        self.spans.extend((spans..blocks).map(|block| {
            let old = block.checked_add_signed(moved);
            let span = old.and_then(|b| before.spans.get(b)).copied();
            span.map_or((last, last), |(a, b)| (a.min(last), b.min(last)))
        }));
        self.measure();
    }

    /// The page number as printed.
    pub fn number(&self, index: usize) -> Option<String> {
        let ready = self.list.get(index)?;
        let section = &ready.source.sections[ready.sheet.section];
        Some(format_number(ready.sheet.number, &section.number_format))
    }

    /// Everything that the pages asked for show.
    pub fn paint(&self, wanted: PageSelection) -> Placed {
        let pages = self.list.iter().enumerate();
        let pages = pages
            .filter(|(index, _)| wanted.contains(*index))
            .map(|(index, ready)| self.paint_one(ready, index))
            .collect();
        Placed {
            pages,
            total: self.list.len(),
            notes: self.notes(),
        }
    }
}

impl Item {
    /// Whether it has pictures or shapes, which are what can fail to be drawn.
    fn has_objects(&self) -> bool {
        match &self.what {
            What::Para(laid, _) => laid.para.has_objects(),
            What::Rows(laid, ..) => laid.has_objects(),
            What::Object(..) => true,
        }
    }
}
