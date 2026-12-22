//! The pages of an open Word document. A worker draws them, and the caret, the selection, and the
//! marks of comments and searches lie over the pictures, so they never wait for a drawing.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::ops::Range;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};

use cowork_office::docs::layout::Placed;
use cowork_office::docs::session::{PageRect, Session};
use cowork_office::render::{RasterOptions, Rect, rasterize};
use rune::{Color, Cursor, Cycle, El, Pixels, ScrollPos, Shadow, Tx, Waker, col, el, row, text};
use rune_kit::Kit;

use super::{Slot, Word, input};
use crate::state::AppState;
use crate::theme::{ThemeTokens, document_color};
use crate::views::preview::pdf::{LatestWorker, waker_for};

const GAP: f32 = 16.;
const MARGIN: f32 = 18.;
/// Pages kept drawn on each side of the ones in view.
const KEPT: usize = 3;
/// Points on screen for each point of the document at 100 %.
const FULL_SIZE: f32 = 96. / 72.;
const PAPER: u32 = 0xff_ff_ff;
const INK: u32 = 0x1a_1a_1a;
const YELLOW: u32 = 0xff_c8_00;
const ORANGE: u32 = 0xff_8c_00;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Zoom {
    Width,
    Percent(u16),
}

/// Where the pages are scrolled to. The renderer reports it outside of state updates.
#[derive(Default)]
struct Scroll {
    offset: [AtomicU32; 2],
    viewport: [AtomicU32; 2],
}

fn load(pair: &[AtomicU32; 2]) -> [f32; 2] {
    [0, 1].map(|i| f32::from_bits(pair[i].load(Ordering::Acquire)))
}

fn store(pair: &[AtomicU32; 2], values: [f32; 2]) {
    for (slot, value) in pair.iter().zip(values) {
        slot.store(value.to_bits(), Ordering::Release);
    }
}

/// Where the worker leaves its pictures.
#[derive(Default)]
struct Desk {
    done: Mutex<Vec<(usize, Drawn)>>,
    landed: AtomicBool,
    newest: AtomicU64,
}

struct Job {
    number: u64,
    placed: Arc<Placed>,
    pages: Vec<usize>,
    scale: f32,
    desk: Arc<Desk>,
    waker: Option<Waker>,
}

pub(super) struct Drawn {
    pixels: Pixels,
    of: Weak<Placed>,
    scale: f32,
}

impl Drawn {
    fn new(placed: &Arc<Placed>, page: usize, scale: f32) -> Option<Self> {
        let options = RasterOptions {
            scale,
            max_side: 4096,
        };
        let picture = rasterize(&placed.pages.get(page)?.page, options).ok()?;
        Some(Self {
            pixels: Pixels::from_rgba(picture.width, picture.height, picture.rgba),
            of: Arc::downgrade(placed),
            scale,
        })
    }

    fn shows(&self, placed: &Arc<Placed>, scale: f32) -> bool {
        std::ptr::eq(self.of.as_ptr(), Arc::as_ptr(placed)) && self.scale == scale
    }
}

fn draw(job: Job) {
    for page in job.pages {
        if job.desk.newest.load(Ordering::Acquire) != job.number {
            return;
        }
        if let Some(drawn) = Drawn::new(&job.placed, page, job.scale) {
            let mut done = job.desk.done.lock().unwrap_or_else(|e| e.into_inner());
            done.push((page, drawn));
            drop(done);
            job.desk.landed.store(true, Ordering::Release);
            if let Some(waker) = &job.waker {
                waker();
            }
        }
    }
}

pub(super) struct View {
    pub(super) zoom: Zoom,
    pane: [f32; 2],
    device: f32,
    visible: Range<usize>,
    scroll: Arc<Scroll>,
    pub(super) drawn: BTreeMap<usize, Drawn>,
    asked: Option<(Weak<Placed>, f32, Vec<usize>)>,
    desk: Arc<Desk>,
    worker: LatestWorker<Job>,
}

impl Default for View {
    fn default() -> Self {
        Self {
            zoom: Zoom::Width,
            // A guess until the first layout has measured it.
            pane: [500., 0.],
            device: 1.,
            visible: 0..1,
            scroll: Arc::default(),
            drawn: BTreeMap::new(),
            asked: None,
            desk: Arc::default(),
            worker: LatestWorker::new("cowork-word-pages"),
        }
    }
}

fn widest(placed: &Placed) -> f32 {
    placed.pages.iter().map(|p| p.page.width).fold(1., f32::max)
}

impl View {
    /// Points on screen for each point of the document.
    pub(super) fn scale(&self, placed: &Placed) -> f32 {
        match self.zoom {
            Zoom::Width => {
                ((self.pane[0] - 2. * MARGIN) / widest(placed)).clamp(0.25, FULL_SIZE * 1.3)
            }
            Zoom::Percent(percent) => f32::from(percent) / 100. * FULL_SIZE,
        }
    }

    fn row(&self, placed: &Placed, page: usize) -> f32 {
        placed
            .pages
            .get(page)
            .map_or(0., |p| p.page.height * self.scale(placed) + GAP)
    }

    /// The top of a page's paper, from the top of the scrolled content.
    fn top(&self, placed: &Placed, page: usize) -> f32 {
        (0..page).map(|i| self.row(placed, i)).sum::<f32>() + GAP / 2.
    }

    fn content_width(&self, placed: &Placed) -> f32 {
        self.pane[0].max(widest(placed) * self.scale(placed) + 2. * MARGIN)
    }

    pub(super) fn page_in_view(&self) -> usize {
        self.visible.start
    }

    /// The page and the place on it, in points, for a place on `page` that may lie beyond its edges.
    pub(super) fn place(&self, placed: &Placed, page: usize, x: f32, y: f32) -> (usize, f32, f32) {
        let scale = self.scale(placed);
        let whole = self.top(placed, page) + y;
        let mut top = GAP / 2.;
        for (i, p) in placed.pages.iter().enumerate() {
            let height = p.page.height * scale;
            if whole < top + height + GAP / 2. || i + 1 == placed.pages.len() {
                let shift =
                    (placed.pages.get(page).map_or(0., |o| o.page.width) - p.page.width) / 2.;
                return (i, x / scale - shift, (whole - top) / scale);
            }
            top += height + GAP;
        }
        (page, x / scale, y / scale)
    }

    /// Asks for the pages in view, and their neighbors, that are not drawn as they are now.
    /// `now` draws them before returning, for a scene that has no later frame.
    pub(super) fn ask(&mut self, session: &Session, now: bool, waker: Option<Waker>) {
        let placed = session.placed();
        let count = placed.pages.len();
        if self.pane[1] <= 0. {
            return;
        }
        let first = self.visible.start.min(count);
        let last = self.visible.end.min(count);
        self.drawn
            .retain(|i, _| *i < count && *i + KEPT >= first && *i < last + KEPT);
        let scale = self.scale(placed) * self.device;
        let mut missing: Vec<usize> = (first.saturating_sub(1)..(last + 1).min(count))
            .filter(|i| !self.drawn.get(i).is_some_and(|d| d.shows(placed, scale)))
            .collect();
        if missing.is_empty() {
            return;
        }
        // The page being typed on comes first, then the ones in view.
        let caret = session.caret().map(|c| c.page);
        missing.sort_by_key(|i| (Some(*i) != caret, !(first..last).contains(i), *i));
        if now {
            for page in missing {
                if let Some(drawn) = Drawn::new(placed, page, scale) {
                    self.drawn.insert(page, drawn);
                }
            }
            return;
        }
        if self.asked.as_ref().is_some_and(|(of, at, pages)| {
            std::ptr::eq(of.as_ptr(), Arc::as_ptr(placed)) && *at == scale && *pages == missing
        }) {
            return;
        }
        self.asked = Some((Arc::downgrade(placed), scale, missing.clone()));
        let number = self.desk.newest.fetch_add(1, Ordering::AcqRel) + 1;
        self.worker.submit(
            Job {
                number,
                placed: Arc::clone(placed),
                pages: missing,
                scale,
                desk: Arc::clone(&self.desk),
                waker,
            },
            draw,
        );
    }

    /// Takes in what the worker finished.
    pub(super) fn land(&mut self) -> bool {
        if !self.desk.landed.swap(false, Ordering::AcqRel) {
            return false;
        }
        let done = std::mem::take(&mut *self.desk.done.lock().unwrap_or_else(|e| e.into_inner()));
        self.drawn.extend(done);
        true
    }

    /// Scrolls until `spot` can be seen. A spot far away lands in the upper part of the pane.
    pub(super) fn reveal(&self, placed: &Placed, spot: &PageRect, key: String, tx: &mut Tx) {
        let [_, height] = load(&self.scroll.viewport);
        let [width, _] = self.pane;
        if height <= 1. {
            return;
        }
        let [x0, y0] = load(&self.scroll.offset);
        let scale = self.scale(placed);
        let y = self.top(placed, spot.page) + spot.rect.y * scale;
        let tall = spot.rect.h * scale;
        const PAD: f32 = 28.;
        let far = y + tall < y0 - height || y > y0 + 2. * height;
        let to_y = if far {
            y - height / 3.
        } else if y - PAD < y0 {
            y - PAD
        } else if y + tall + PAD > y0 + height {
            y + tall + PAD - height
        } else {
            y0
        };
        let all = self.content_width(placed);
        let to_x = if all <= width + 1. {
            0.
        } else {
            let paper = placed
                .pages
                .get(spot.page)
                .map_or(0., |p| p.page.width * scale);
            let x = (all - paper) / 2. + spot.rect.x * scale;
            if x - PAD < x0 {
                x - PAD
            } else if x + PAD > x0 + width {
                x + PAD - width
            } else {
                x0
            }
        };
        if (to_y - y0).abs() > 0.5 || (to_x - x0).abs() > 0.5 {
            tx.scroll_to_instant(key, to_x.max(0.), to_y.max(0.));
        }
    }
}

/// The colors of what lies over a page. Pages are white in every theme, so these don't follow it.
#[derive(Clone, Copy)]
struct Marks {
    paper: Color,
    ink: Color,
    selection: Color,
    found: Color,
    current: Color,
    comment: Color,
    shadow: Color,
    accent: Color,
}

impl Marks {
    fn new(k: &Kit, t: &ThemeTokens) -> Self {
        let ink = document_color(INK);
        Self {
            paper: document_color(PAPER),
            ink,
            selection: k.alpha(t.accent, 0.26),
            found: k.alpha(document_color(YELLOW), 0.34),
            current: k.alpha(document_color(ORANGE), 0.42),
            comment: k.alpha(document_color(YELLOW), 0.2),
            shadow: k.alpha(ink, 0.18),
            accent: t.accent,
        }
    }
}

static BLINK: Cycle = Cycle {
    period: 1.06,
    phase: 0.,
    stops: &[(0., 1.), (0.5, 1.), (0.51, 0.), (0.99, 0.), (1., 1.)],
    still: 1.,
    fps: 10.,
};

fn mark(rect: Rect, scale: f32, color: Color) -> El {
    el().absolute(rect.x * scale, rect.y * scale)
        .size(rect.w * scale, rect.h * scale)
        .fill(color)
        .a11y_hidden()
        .inert()
}

fn paper(s: &AppState, slot: Slot, index: usize, marks: &Marks, t: &ThemeTokens) -> El {
    let Some(word) = slot.get(s) else {
        return el();
    };
    let placed = word.session.placed();
    let Some(page) = placed.pages.get(index) else {
        return el();
    };
    let scale = word.view.scale(placed);
    let (w, h) = (page.page.width * scale, page.page.height * scale);
    let mut paper = el()
        .key(slot.key(&format!("page-{index}")))
        .size(w, h)
        .fill(marks.paper)
        .box_shadow(Shadow {
            x: 0.,
            y: 1.,
            blur: 5.,
            spread: 0.,
            color: marks.shadow,
            inset: false,
        })
        .role("group")
        .label(format!("Page {}", page.number))
        .cursor(Cursor::Text)
        .on_drag(move |s: &mut AppState, d, tx| input::drag(s, slot, index, d, tx))
        .on_secondary_press_local(move |s: &mut AppState, at, tx| {
            input::context_menu(s, slot, index, at, tx);
        });
    if let Some(drawn) = word.view.drawn.get(&index) {
        paper = paper.child(
            el().key("picture")
                .absolute(0., 0.)
                .size(w, h)
                .pixels(&drawn.pixels)
                .a11y_hidden()
                .inert(),
        );
    }
    let here = |rects: Vec<PageRect>| rects.into_iter().filter(|r| r.page == index);
    if word.comments_shown() {
        for (id, spot) in word.session.comment_rects() {
            if spot.page == index {
                let active = word.active_comment.as_deref() == Some(id.as_str());
                let color = if active { marks.found } else { marks.comment };
                paper = paper.child(mark(spot.rect, scale, color));
            }
        }
    }
    if let Some(find) = &word.find {
        for (i, found) in find.found.iter().enumerate() {
            let color = if i == find.at {
                marks.current
            } else {
                marks.found
            };
            for spot in here(word.session.match_rects(found)) {
                paper = paper.child(mark(spot.rect, scale, color));
            }
        }
    }
    for spot in here(word.session.selection()) {
        paper = paper.child(mark(spot.rect, scale, marks.selection));
    }
    if word.editable
        && word.focused
        && let Some(caret) = word.session.caret().filter(|c| c.page == index)
    {
        let (x, y) = (caret.rect.x * scale, caret.rect.y * scale);
        let tall = (caret.rect.h * scale).max(8.);
        if let Some(draft) = &word.composing {
            let mut style = t.body;
            style.size = tall * 0.74;
            style.line_height = tall;
            paper = paper.child(
                el().absolute(x, y)
                    .fill(marks.paper)
                    .border_sides([0., 0., 1.5, 0.], marks.accent)
                    .child(text(draft.as_str()).font(style).color(marks.ink))
                    .inert(),
            );
        }
        paper = paper.child(
            el().key("caret")
                .absolute(x - 0.75, y)
                .size(1.5, tall)
                .fill(marks.ink)
                .cycle(BLINK)
                .ime_cursor()
                .a11y_hidden()
                .inert(),
        );
    }
    paper
}

/// The scrolling pages.
pub(super) fn pages(s: &AppState, word: &Word, slot: Slot, k: &Kit, t: &ThemeTokens) -> El {
    let placed = word.session.placed();
    let scale = word.view.scale(placed);
    let marks = Marks::new(k, t);
    let tokens = *t;
    let scroll = Arc::clone(&word.view.scroll);
    let list = col()
        .key("list")
        .w_full()
        .min_w(word.view.content_width(placed))
        .growth(s.motion_tokens().growth_spec())
        .virtual_rows(
            placed.pages.len(),
            word.view.row(placed, 0).max(1.),
            move |_: &AppState, i| Cow::Owned(slot.key(&format!("row-{i}"))),
            move |s: &AppState, i| {
                row()
                    .w_full()
                    .py(GAP / 2.)
                    .justify_center()
                    .child(paper(s, slot, i, &marks, &tokens))
            },
        )
        .virtual_row_heights(move |s: &AppState, i| {
            slot.get(s).map(|w| w.view.row(w.session.placed(), i))
        })
        .virtual_row_heights_version((word.session.revision(), scale.to_bits()))
        .on_visible_rows(move |s: &mut AppState, range| {
            if slot.get(s).is_none_or(|w| w.view.visible == range) {
                return false;
            }
            let (now, waker) = (s.scene_mode, waker_for(s));
            if let Some(word) = slot.get_mut(s) {
                word.view.visible = range;
                word.view.ask(&word.session, now, waker);
            }
            true
        });
    let label = if word.editable {
        "Document"
    } else {
        "Document preview"
    };
    el().key(slot.key("pane"))
        .grow(1.)
        .shrink()
        .min_w(0.)
        .min_h(0.)
        .on_layout_tx(move |s: &mut AppState, [_, _, w, h], tx| measured(s, slot, w, h, tx))
        .child(
            col()
                .key(slot.key("pages"))
                .w_full()
                .h_full()
                .min_h(0.)
                .fill(t.sidebar_bg)
                .scroll_xy()
                .role(if word.editable { "textbox" } else { "document" })
                .label(label)
                .a11y_value(if word.editable {
                    word.session.paragraph()
                } else {
                    ""
                })
                .focusable(true)
                .no_focus_ring()
                .on_key(move |s: &mut AppState, ev, tx| input::key(s, slot, ev, tx))
                .on_focus_change(move |s: &mut AppState, on, _| {
                    if let Some(word) = slot.get_mut(s) {
                        word.focused = on;
                        word.composing = None;
                    }
                })
                .on_scroll_offset(move |at: ScrollPos| {
                    store(&scroll.offset, at.offset);
                    store(&scroll.viewport, at.viewport);
                })
                .child(list),
        )
}

fn measured(s: &mut AppState, slot: Slot, w: f32, h: f32, tx: &mut Tx) {
    let (now, waker, device) = (s.scene_mode, waker_for(s), tx.scale());
    let Some(word) = slot.get_mut(s) else {
        tx.live_only();
        return;
    };
    let view = &mut word.view;
    // Sub-pixel changes during a drag of the pane's edge would redraw every page for nothing.
    if (view.pane[0] - w).abs() < 2. && (view.pane[1] - h).abs() < 2. && view.device == device {
        tx.live_only();
        return;
    }
    view.pane = [w, h];
    view.device = device;
    view.ask(&word.session, now, waker);
    tx.instant();
}
