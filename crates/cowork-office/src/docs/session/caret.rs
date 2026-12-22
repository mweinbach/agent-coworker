//! Where the caret and the selection are on the pages, and how keys and clicks move them.

use std::ops::Range;
use std::sync::Arc;

use unicode_segmentation::UnicodeSegmentation as _;

use super::{Match, Session, Spot};
use crate::docs::content::Para;
use crate::docs::layout::{BoxKind, PlacedPage, TextLine};
use crate::render::Rect;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Back,
    Forward,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Motion {
    Character(Side),
    Word(Side),
    /// To an end of the line.
    Line(Side),
    /// To an end of the paragraph, or on to the next one.
    Paragraph(Side),
    /// To an end of the document.
    Document(Side),
    Up,
    Down,
}

/// An area of a page in points. Pages count from 0.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PageRect {
    pub page: usize,
    pub rect: Rect,
}

/// How far below the baseline a caret goes, as a share of its height above it.
const DESCENT: f32 = 0.27;
/// Width drawn for a selected line end or empty paragraph.
const LINE_END: f32 = 4.0;

/// A line on a page.
#[derive(Debug, Clone)]
struct Here {
    page: Arc<PlacedPage>,
    line: usize,
}

impl Here {
    fn line(&self) -> &TextLine {
        &self.page.lines[self.line]
    }
}

/// The area of the text between two offsets that is on this line. `through` also marks the end of
/// the paragraph.
fn covered(line: &TextLine, start: usize, end: usize, through: bool) -> Option<Rect> {
    let (from, to) = (start.max(line.start), end.min(line.end));
    let tail = through && line.last;
    if from > to || from == to && !tail {
        return None;
    }
    // Text in two directions has carets out of order, so take the whole span.
    let carets = line.carets.iter().filter(|c| from <= c.0 && c.0 <= to);
    let xs = carets.map(|c| c.1);
    let left = xs.clone().fold(f32::INFINITY, f32::min);
    let right = xs.fold(f32::NEG_INFINITY, f32::max);
    let width = right - left + if tail { LINE_END } else { 0.0 };
    left.is_finite()
        .then(|| Rect::new(left, line.rect.y, width, line.rect.h))
}

fn caret_x(line: &TextLine, offset: usize) -> f32 {
    line.carets
        .iter()
        .rfind(|c| c.0 <= offset)
        .or(line.carets.first())
        .map_or(line.rect.x, |c| c.1)
}

fn off(value: f32, from: f32, length: f32) -> f32 {
    (from - value).max(value - from - length).max(0.0)
}

fn inside(rect: &Rect, x: f32, y: f32) -> bool {
    (rect.x..rect.x + rect.w).contains(&x) && (rect.y..rect.y + rect.h).contains(&y)
}

/// The innermost table cell at a point.
fn cell_at(page: &PlacedPage, x: f32, y: f32) -> Option<(&str, Rect)> {
    page.boxes
        .iter()
        .filter(|b| matches!(b.kind, BoxKind::Cell(..)) && inside(&b.rect, x, y))
        .min_by(|a, b| (a.rect.w * a.rect.h).total_cmp(&(b.rect.w * b.rect.h)))
        .map(|b| (b.block.as_str(), b.rect))
}

fn middle(line: &TextLine) -> (f32, f32) {
    (
        line.rect.x + line.rect.w.min(2.0) / 2.0,
        line.rect.y + line.rect.h / 2.0,
    )
}

impl Session {
    pub fn anchor(&self) -> &Spot {
        &self.anchor
    }

    pub fn focus(&self) -> &Spot {
        &self.focus
    }

    pub(super) fn moved(&mut self) {
        self.goal = None;
        self.upstream = false;
        self.burst = None;
        self.pending = None;
    }

    /// The place one character or word away.
    pub(super) fn beside(&self, from: &Spot, side: Side, word: bool) -> Spot {
        let text = self.text(&from.block);
        let at = |offset| Spot {
            block: from.block.clone(),
            offset,
        };
        let offset = from.offset.min(text.len());
        match side {
            Side::Back if offset > 0 => {
                let before = &text[..offset];
                let start = if word {
                    before
                        .split_word_bound_indices()
                        .rfind(|(_, w)| !w.trim().is_empty())
                        .map(|(i, _)| i)
                } else {
                    before.grapheme_indices(true).next_back().map(|(i, _)| i)
                };
                at(start.unwrap_or(0))
            }
            Side::Forward if offset < text.len() => {
                let after = &text[offset..];
                let length = if word {
                    after
                        .split_word_bound_indices()
                        .find(|(_, w)| !w.trim().is_empty())
                        .map(|(i, w)| i + w.len())
                } else {
                    after.graphemes(true).next().map(str::len)
                };
                at(offset + length.unwrap_or(after.len()))
            }
            _ => {
                let Some(index) = self.index.get(&from.block) else {
                    return from.clone();
                };
                let next = match side {
                    Side::Back => index.checked_sub(1),
                    Side::Forward => Some(index + 1),
                };
                let Some(para) = next.and_then(|i| self.paras.get(i)) else {
                    return from.clone();
                };
                Spot {
                    block: para.id.clone(),
                    offset: if side == Side::Back {
                        para.text.len()
                    } else {
                        0
                    },
                }
            }
        }
    }

    pub(super) fn word_at(&self, spot: &Spot) -> (usize, usize) {
        let text = self.text(&spot.block);
        let mut found = (text.len(), text.len());
        for (i, word) in text.split_word_bound_indices() {
            let end = i + word.len();
            // At the end of a word, that word rather than the space after it.
            if i <= spot.offset && spot.offset < end
                || spot.offset == end && !word.trim().is_empty()
            {
                found = (i, end);
                break;
            }
        }
        found
    }

    /// The lines of a paragraph. A header is on many pages, so the page last clicked decides.
    fn lines_of(&self, block: &str) -> Vec<Here> {
        let on = |page: usize| -> Vec<Here> {
            let Some(page) = self.pages.page(page) else {
                return Vec::new();
            };
            let lines = page.lines.iter().enumerate();
            let own = lines.filter(|(_, l)| l.block == block);
            own.map(|(line, _)| Here {
                page: page.clone(),
                line,
            })
            .collect()
        };
        if self.part == self.docx().main
            && let Some(index) = self.index.get(block)
        {
            let span = self.pages.span(self.blocks[*index]);
            let pages = span.map_or(0..0, |(first, last)| first..last + 1);
            // A long table has many paragraphs, each on few of its pages.
            let is_long = pages.len() > 2;
            return pages
                .filter(|p| !is_long || self.pages.shows(*p, block))
                .flat_map(on)
                .collect();
        }
        let here = on(self.page);
        if !here.is_empty() {
            return here;
        }
        // The page that was clicked can be gone, or have another header now.
        (0..self.pages.len())
            .map(on)
            .find(|lines| !lines.is_empty())
            .unwrap_or_default()
    }

    /// The line a spot is on.
    fn line_of(&self, spot: &Spot, upstream: bool) -> Option<Here> {
        let mut lines = self.lines_of(&spot.block);
        let holds = |h: &Here| {
            let l = h.line();
            l.start <= spot.offset && spot.offset <= l.end
        };
        let mut found = (0..lines.len()).filter(|i| holds(&lines[*i]));
        let first = found.next();
        let second = found.next();
        let at = match (first, second) {
            // The end of one line is also the start of the next.
            (Some(a), Some(b)) if !upstream && lines[a].line().end == spot.offset => b,
            (Some(a), _) => a,
            _ => lines.iter().rposition(|h| h.line().start <= spot.offset)?,
        };
        Some(lines.swap_remove(at))
    }

    /// Where to draw the caret. `None` while its page is not laid out.
    pub fn caret(&self) -> Option<PageRect> {
        self.caret_of(&self.focus, self.upstream)
    }

    fn caret_of(&self, spot: &Spot, upstream: bool) -> Option<PageRect> {
        let here = self.line_of(spot, upstream)?;
        let line = here.line();
        let above = line.baseline - line.rect.y;
        let height = (above * (1.0 + DESCENT)).min(line.rect.h).max(4.0);
        Some(PageRect {
            page: here.page.index,
            rect: Rect::new(caret_x(line, spot.offset), line.rect.y, 1.0, height),
        })
    }

    /// The lines of a page that the caret can go to now, with the numbers of their paragraphs.
    fn own_lines(&self, page: usize) -> Vec<(usize, TextLine)> {
        if self.part != self.docx().main && page != self.page {
            return Vec::new();
        }
        let page = self.pages.page(page);
        let lines = page.iter().flat_map(|p| &p.lines);
        lines
            .filter_map(|l| Some((*self.index.get(&l.block)?, l.clone())))
            .collect()
    }

    /// The selected areas of a page.
    pub fn selection_on(&self, page: usize) -> Vec<Rect> {
        let (from, to) = self.range();
        let (Some(first), Some(last)) = (self.index.get(&from.block), self.index.get(&to.block))
        else {
            return Vec::new();
        };
        if !self.has_selection() {
            return Vec::new();
        }
        let area = |(para, line): (usize, TextLine)| {
            if !(first..=last).contains(&&para) {
                return None;
            }
            let start = if para == *first { from.offset } else { 0 };
            let end = if para == *last { to.offset } else { usize::MAX };
            covered(&line, start, end, para < *last)
        };
        self.own_lines(page).into_iter().filter_map(area).collect()
    }

    /// Where the selection begins, or the caret when nothing is selected.
    pub fn selection_start(&self) -> Option<PageRect> {
        let (from, to) = self.range();
        if self.has_selection() {
            let end = if from.block == to.block {
                to.offset
            } else {
                usize::MAX
            };
            let found = self.cover(&from.block, from.offset..end, from.block != to.block);
            if let Some(first) = found.first() {
                return Some(*first);
            }
        }
        self.caret()
    }

    /// The areas of matches on a page, with their numbers in `found`, which is in reading order.
    pub fn matches_on(&self, page: usize, found: &[Match]) -> Vec<(usize, Rect)> {
        let of = |m: &Match| self.index.get(&m.block).copied().unwrap_or(0);
        let mut out = Vec::new();
        for (para, line) in self.own_lines(page) {
            let first = found.partition_point(|m| of(m) < para);
            let own = found[first..].iter().take_while(|m| of(m) == para);
            for (index, m) in own.enumerate() {
                let area = covered(&line, m.start, m.end, false);
                out.extend(area.map(|area| (first + index, area)));
            }
        }
        out
    }

    pub fn match_rects(&self, found: &Match) -> Vec<PageRect> {
        self.cover(&found.block, found.start..found.end, false)
    }

    /// The text on a page that comments are about: comment id and area.
    pub fn comments_on(&self, page: usize) -> Vec<(String, Rect)> {
        let lines = self.own_lines(page);
        let mut out = Vec::new();
        for same in lines.chunk_by(|a, b| a.0 == b.0) {
            let para = &self.paras[same[0].0];
            for (id, start, end) in &para.comments {
                let areas = same
                    .iter()
                    .filter_map(|l| covered(&l.1, *start, *end, false));
                let before = out.len();
                out.extend(areas.map(|area| (id.clone(), area)));
                // A comment on no text is where its mark is.
                if out.len() == before {
                    let mark = self.comment_mark(para, *start).filter(|p| p.page == page);
                    out.extend(mark.map(|mark| (id.clone(), mark.rect)));
                }
            }
        }
        out
    }

    fn comment_mark(&self, para: &Para, offset: usize) -> Option<PageRect> {
        let spot = Spot {
            block: para.id.clone(),
            offset,
        };
        self.caret_of(&spot, false)
    }

    /// Where the text of a comment begins.
    pub fn comment_spot(&self, id: &str) -> Option<PageRect> {
        self.paras.iter().find_map(|para| {
            let (_, start, end) = para.comments.iter().find(|c| c.0 == id)?;
            let areas = self.cover(&para.id, *start..*end, false);
            areas
                .first()
                .copied()
                .or_else(|| self.comment_mark(para, *start))
        })
    }

    /// Areas of part of a paragraph. `through` also marks the end of the paragraph.
    fn cover(&self, block: &str, text: Range<usize>, through: bool) -> Vec<PageRect> {
        let area = |here: Here| {
            let rect = covered(here.line(), text.start, text.end, through)?;
            let page = here.page.index;
            Some(PageRect { page, rect })
        };
        self.lines_of(block).into_iter().filter_map(area).collect()
    }

    fn part_of(&self, block: &str) -> Option<String> {
        self.editor.find_para(block).ok().map(|at| at.part)
    }

    /// The place in the text nearest to a point on a page. `any_part` includes headers and notes.
    fn nearest(&self, page: usize, x: f32, y: f32, part: &str) -> Option<(Spot, bool)> {
        let placed = self.pages.page(page)?;
        let cell = cell_at(&placed, x, y).map(|c| c.1);
        let main = self.docx().main == part;
        let in_part = |l: &&TextLine| {
            if main {
                self.index.contains_key(&l.block) && self.part == part
                    || self.part_of(&l.block).as_deref() == Some(part)
            } else {
                self.part_of(&l.block).as_deref() == Some(part)
            }
        };
        let in_cell = |l: &&TextLine| {
            cell.is_none_or(|c| {
                let (mx, my) = middle(l);
                inside(&c, mx, my)
            })
        };
        let distance = |l: &&TextLine| {
            let dy = off(y, l.rect.y, l.rect.h);
            let dx = off(x, l.rect.x, l.rect.w);
            (dy, dx)
        };
        let order = |a: &&TextLine, b: &&TextLine| {
            let (a, b) = (distance(a), distance(b));
            a.0.total_cmp(&b.0).then(a.1.total_cmp(&b.1))
        };
        let lines = || placed.lines.iter().filter(in_part);
        let line = lines()
            .filter(in_cell)
            .min_by(order)
            .or_else(|| lines().min_by(order))?;
        Some(self.on_line(line, x))
    }

    /// The caret position on a line nearest to a point across it.
    fn on_line(&self, line: &TextLine, x: f32) -> (Spot, bool) {
        let offset = line
            .carets
            .iter()
            .min_by(|a, b| (a.1 - x).abs().total_cmp(&(b.1 - x).abs()))
            .map_or(line.start, |c| c.0);
        let upstream = !line.last && offset == line.end;
        let spot = Spot {
            block: line.block.clone(),
            offset,
        };
        (spot, upstream)
    }

    /// A click or drag at a point on a page. Two clicks select a word and three a paragraph; two
    /// clicks also go into and out of a header, footer, or note.
    pub fn press(&mut self, page: usize, x: f32, y: f32, clicks: u32, extend: bool) {
        let main = self.docx().main.clone();
        if clicks == 2 && !extend {
            let near = self.pages.page(page).and_then(|p| {
                p.lines
                    .iter()
                    .find(|l| off(y, l.rect.y, l.rect.h) == 0.0)
                    .map(|l| l.block.clone())
            });
            let part = near.and_then(|b| self.part_of(&b)).unwrap_or(main);
            self.page = page;
            if part != self.part {
                self.part = part;
                self.read_part();
            }
        } else if self.part != main && page != self.page && !extend {
            self.part = main;
            self.read_part();
        }
        let part = self.part.clone();
        let Some((spot, upstream)) = self.nearest(page, x, y, &part) else {
            return;
        };
        self.moved();
        self.page = page;
        self.focus = spot;
        self.focus.offset = self.snap(&self.focus);
        self.upstream = upstream;
        if extend {
            return;
        }
        self.anchor = self.focus.clone();
        match clicks {
            0 | 1 => {}
            2 => {
                let (start, end) = self.word_at(&self.focus);
                self.anchor.offset = start;
                self.focus.offset = end;
            }
            _ => {
                self.anchor.offset = 0;
                self.focus.offset = self.text(&self.focus.block).len();
            }
        }
    }

    /// Whether the point is in the selection.
    pub fn selects(&self, page: usize, x: f32, y: f32) -> bool {
        self.selection_on(page).iter().any(|r| inside(r, x, y))
    }

    pub fn select_all(&mut self) {
        let (Some(first), Some(last)) = (self.paras.first(), self.paras.last()) else {
            return;
        };
        self.anchor = Spot {
            block: first.id.clone(),
            offset: 0,
        };
        self.focus = Spot {
            block: last.id.clone(),
            offset: last.text.len(),
        };
        self.moved();
    }

    /// Moves the caret. `extend` keeps the other end of the selection where it is.
    pub fn go(&mut self, motion: Motion, extend: bool) {
        let mut goal = None;
        let mut upstream = false;
        let line = self.line_of(&self.focus, self.upstream);
        let line = line.map(|here| here.line().clone());
        let collapse = self.has_selection() && !extend;
        let (from, to) = self.range();
        let next = match motion {
            Motion::Character(side) if collapse => {
                if side == Side::Back {
                    from
                } else {
                    to
                }
            }
            Motion::Character(side) => self.beside(&self.focus, side, false),
            Motion::Word(side) => self.beside(&self.focus, side, true),
            Motion::Line(side) => {
                let mut spot = self.focus.clone();
                if let Some(line) = line {
                    if side == Side::Back {
                        spot.offset = line.start;
                    } else {
                        // A line break belongs to its line, but the caret goes before it.
                        let text = self.text(&line.block);
                        let own = text.get(line.start..line.end).unwrap_or_default();
                        let hard = own.ends_with(['\n', '\u{c}', '\u{b}']);
                        spot.offset = line.end - usize::from(hard);
                        upstream = !line.last && !hard;
                    }
                }
                spot
            }
            Motion::Paragraph(side) => {
                let end = match side {
                    Side::Back => 0,
                    Side::Forward => self.text(&self.focus.block).len(),
                };
                let mut spot = self.focus.clone();
                if spot.offset == end {
                    spot = self.beside(&spot, side, false);
                }
                spot.offset = match side {
                    Side::Back => 0,
                    Side::Forward => self.text(&spot.block).len(),
                };
                spot
            }
            Motion::Document(side) => {
                let para = match side {
                    Side::Back => self.paras.first(),
                    Side::Forward => self.paras.last(),
                };
                para.map_or_else(
                    || self.focus.clone(),
                    |p| Spot {
                        block: p.id.clone(),
                        offset: if side == Side::Back { 0 } else { p.text.len() },
                    },
                )
            }
            Motion::Up | Motion::Down => {
                let x = self
                    .goal
                    .or_else(|| self.caret().map(|c| c.rect.x))
                    .unwrap_or(0.0);
                goal = Some(x);
                match self.vertical(motion == Motion::Down, x) {
                    Some((page, spot, end)) => {
                        self.page = page;
                        upstream = end;
                        spot
                    }
                    // Past the first or last line, the caret goes to the end of the text.
                    None => {
                        let mut spot = self.focus.clone();
                        spot.offset = if motion == Motion::Down {
                            self.text(&spot.block).len()
                        } else {
                            0
                        };
                        spot
                    }
                }
            }
        };
        self.moved();
        self.focus = next;
        self.focus.offset = self.snap(&self.focus);
        self.upstream = upstream;
        self.goal = goal;
        if !extend {
            self.anchor = self.focus.clone();
        }
    }

    /// The place above or below the caret.
    fn vertical(&self, down: bool, x: f32) -> Option<(usize, Spot, bool)> {
        let here = self.line_of(&self.focus, self.upstream)?;
        let (placed, at) = (&here.page, here.line);
        let page = placed.index;
        let line = &placed.lines[at];
        let (mx, my) = middle(line);
        let ours = |l: &&TextLine| self.index.contains_key(&l.block);
        let further = |a: f32, b: f32| if down { a > b + 0.5 } else { a < b - 0.5 };
        let pick = |line: &TextLine, page: usize| {
            let (spot, upstream) = self.on_line(line, x);
            Some((page, spot, upstream))
        };
        // The first line, going this way, of the column of text that the point is in.
        let first_in = |page: &'_ PlacedPage, area: &Rect| {
            let lines = page.lines.iter().filter(ours).filter(|l| {
                let (mx, my) = middle(l);
                inside(area, mx, my)
            });
            let near = |l: &TextLine| (l.rect.y, off(x, l.rect.x, l.rect.w));
            let order = |a: &&TextLine, b: &&TextLine| {
                let (a, b) = (near(a), near(b));
                let y = if down {
                    a.0.total_cmp(&b.0)
                } else {
                    b.0.total_cmp(&a.0)
                };
                y.then(a.1.total_cmp(&b.1))
            };
            lines.min_by(order).cloned()
        };
        let mut skip: Option<String> = None;
        if let Some((table, cell)) = cell_at(placed, mx, my) {
            let rest = if down {
                Rect::new(cell.x, line.rect.y + line.rect.h, cell.w, {
                    (cell.y + cell.h - line.rect.y - line.rect.h).max(0.0)
                })
            } else {
                Rect::new(cell.x, cell.y, cell.w, (line.rect.y - cell.y).max(0.0))
            };
            if let Some(next) = first_in(placed, &rest) {
                return pick(&next, page);
            }
            let rows = placed
                .boxes
                .iter()
                .filter(|b| b.block == table && matches!(b.kind, BoxKind::Cell(..)))
                .filter(|b| {
                    if down {
                        b.rect.y >= cell.y + cell.h - 1.0
                    } else {
                        b.rect.y + b.rect.h <= cell.y + 1.0
                    }
                });
            let next = rows.min_by(|a, b| {
                let key = |r: &Rect| ((r.y - cell.y).abs(), off(x, r.x, r.w));
                let (a, b) = (key(&a.rect), key(&b.rect));
                a.0.total_cmp(&b.0).then(a.1.total_cmp(&b.1))
            });
            if let Some(next) = next
                && let Some(line) = first_in(placed, &next.rect)
            {
                return pick(&line, page);
            }
            skip = Some(table.to_owned());
        }
        let in_table = |p: &PlacedPage, l: &TextLine, table: &str| {
            let (mx, my) = middle(l);
            p.boxes
                .iter()
                .any(|b| b.block == table && inside(&b.rect, mx, my))
        };
        let mut at = (page, at);
        let mut next_page = placed.clone();
        loop {
            at = if down {
                if at.1 + 1 < next_page.lines.len() {
                    (at.0, at.1 + 1)
                } else {
                    next_page = self.pages.page(at.0 + 1)?;
                    (at.0 + 1, 0)
                }
            } else if at.1 > 0 {
                (at.0, at.1 - 1)
            } else {
                next_page = self.pages.page(at.0.checked_sub(1)?)?;
                (at.0 - 1, next_page.lines.len())
            };
            let Some(next) = next_page.lines.get(at.1) else {
                continue;
            };
            if !ours(&next) {
                continue;
            }
            if at.0 == page
                && (skip.as_deref().is_some_and(|t| in_table(placed, next, t))
                    // The same line can be in pieces around a picture.
                    || !further(next.rect.y, line.rect.y)
                        && off(next.rect.x, line.rect.x, line.rect.w) < 20.0)
            {
                continue;
            }
            let (nx, ny) = middle(next);
            let Some((table, cell)) = cell_at(&next_page, nx, ny) else {
                return pick(next, at.0);
            };
            // Into a table: the cell under the caret rather than the first or last one.
            let beside = next_page
                .boxes
                .iter()
                .filter(|b| b.block == table && matches!(b.kind, BoxKind::Cell(..)))
                .filter(|b| off(b.rect.y + b.rect.h / 2.0, cell.y, cell.h) == 0.0)
                .min_by(|a, b| off(x, a.rect.x, a.rect.w).total_cmp(&off(x, b.rect.x, b.rect.w)))
                .and_then(|b| first_in(&next_page, &b.rect));
            return pick(beside.as_ref().unwrap_or(next), at.0);
        }
    }
}
