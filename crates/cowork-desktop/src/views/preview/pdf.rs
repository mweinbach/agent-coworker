//! Native PDF preview powered by Darkline's `reader-core` engine.
//!
//! Only the native file reader opens the selected file; `PdfPreview::new` parses its authorized,
//! capped byte snapshot via [`Document::from_bytes`] so subsequent renders, text extraction, and
//! searches never reopen the filesystem path. Pages render on Darkline's background
//! [`PageRenderer`] as low-resolution whole-page previews under sharp 512 px tiles at the
//! display's quantized scale, with solid-color tile detection and zero-copy buffer handoff.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::ops::Range;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use reader_core::{
    CancelToken, Document, ErrorKind, FindEvent, FindRequest, Granularity, LinkTarget, NamedAction,
    PageLink, PageMatches, PageRenderer, Point, Query, Rect, RenderRequest, SearchHit,
    SearchOptions, SearchOrder, Selection, Size, TILE, TextMatch, TextPos, Tile, TileJob, TileKey,
    TileKind,
};
use rune::{
    Color, Cursor, Drag, El, Key, Phase, Pixels, PointerEvent, ScrollPos, TextEdit, Tx, Waker,
    WheelEvent, col, el, row, text,
};
use rune_kit::{Kit, TextInput, glyphs};

use crate::actions::{Action, ShellAction};
use crate::state::{AppState, PreviewImage};
use crate::theme::{ThemeTokens, layout};
use crate::views::base::{
    FilledInput, ToolbarButton, composer_shadows, hairline, icons as base_icons,
};
use crate::views::chat::icons as chat_icons;
use crate::views::shell::icons as shell_icons;

const PAGE_PADDING: f32 = 20.0;
const PAGE_GAP: f32 = 16.0;
const MIN_ZOOM: f32 = 0.25;
const MAX_ZOOM: f32 = 8.0;
const ZOOM_STEPS: &[f32] = &[
    0.25, 0.33, 0.5, 0.67, 0.75, 1.0, 1.25, 1.5, 2.0, 2.5, 3.0, 4.0, 5.0, 6.0, 8.0,
];
const DEFAULT_VIEWPORT: [f32; 2] = [640.0, 720.0];
const FIND_INPUT_KEY: &str = "pdf-find-input";
const TOOLBAR_HEIGHT: f32 = 36.0;

fn scroll_key(doc_id: u64) -> String {
    format!("pdf-scroll-{doc_id}")
}
/// Overscan (in points) above and below the viewport when mounting virtualized pages.
const MOUNT_OVERSCAN: f32 = 240.0;
/// Byte budget for Darkline's shared tile cache (128 MiB).
const RENDER_BUDGET: usize = 128 << 20;
/// Hold previous-zoom tiles briefly while the new zoom's tiles land to avoid patch-by-patch flash.
const ZOOM_HOLD: Duration = Duration::from_millis(150);
/// Minimum scroll travel (in points) before triggering a tile-plan sync when page range is unchanged.
const SCROLL_SYNC_STEP: f32 = 96.0;
/// Minimum interval between rapid find-in-PDF hit updates processed on the UI thread.
const MAX_FIND_DRAIN_PER_POLL: usize = 64;
/// Margin (in points) around a page when starting a new text selection by pointer press.
const SELECT_HIT_SLACK: f32 = 8.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum PdfZoomMode {
    #[default]
    FitWidth,
    FitPage,
    Custom,
}

struct InitialPreview {
    key: TileKey,
    pixels: Pixels,
    solid: Option<Color>,
}

/// Immutable handle to an opened PDF snapshot stored inside [`PreviewImage::Pdf`].
///
/// Cheap to clone across `active_file_preview` and `open_file_previews`. Per-document viewport,
/// zoom, scroll, selection, and search state live in [`PdfViewerState`] on `PreviewUiState`,
/// keyed by [`Document::id`].
#[derive(Clone)]
pub struct PdfPreview {
    doc: Document,
    sizes: Arc<Vec<Size>>,
    sizes_exact: bool,
    initial_preview: Arc<InitialPreview>,
}

impl std::fmt::Debug for PdfPreview {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PdfPreview")
            .field("doc_id", &self.doc.id())
            .field("page_count", &self.sizes.len())
            .field("sizes_exact", &self.sizes_exact)
            .finish_non_exhaustive()
    }
}

impl PartialEq for PdfPreview {
    fn eq(&self, other: &Self) -> bool {
        self.doc.id() == other.doc.id()
    }
}

impl Eq for PdfPreview {}

fn sanitize_size(size: Size) -> Size {
    if size.w.is_finite() && size.h.is_finite() && size.w > 0.0 && size.h > 0.0 {
        size
    } else {
        Size::new(612.0, 792.0)
    }
}

/// Preview scale for a page: ~640 px on its long side, matching Darkline's desktop viewer.
fn preview_scale(size: Size) -> f32 {
    (640.0 / size.w.max(size.h).max(1.0)).clamp(0.2, 1.5)
}

fn preview_key(doc_id: u64, page: usize, size: Size, layers: u64) -> TileKey {
    TileKey::preview(doc_id, page, preview_scale(size)).with_layers(layers)
}

/// Decodes a solid tile's sRGB RGBA8 bytes into Rune's linear sRGB `Color`, matching GPU sampling
/// of adjacent `Pixels` tiles.
fn solid_color(solid: Option<[u8; 4]>) -> Color {
    solid.map_or(Color::WHITE, |[r, g, b, a]| Color {
        r: rune::color::srgb_decode(r as f32 / 255.0),
        g: rune::color::srgb_decode(g as f32 / 255.0),
        b: rune::color::srgb_decode(b as f32 / 255.0),
        a: a as f32 / 255.0,
    })
}

fn solid_bytes(data: &[u8]) -> Option<[u8; 4]> {
    let first: [u8; 4] = data.get(..4)?.try_into().ok()?;
    data.as_chunks::<4>()
        .0
        .iter()
        .all(|p| *p == first)
        .then_some(first)
}

impl PdfPreview {
    /// Opens a PDF from an authorized, complete byte snapshot and renders page 0's preview so the
    /// first frame displays immediately without hitting the UI thread.
    pub(crate) fn new(bytes: Vec<u8>) -> Result<Self, String> {
        let doc = Document::from_bytes(bytes, None).map_err(|err| match err.kind {
            ErrorKind::Encrypted => "The file is password protected.".to_string(),
            ErrorKind::Truncated => "The file is incomplete or truncated.".to_string(),
            _ => "The file is invalid or unreadable.".to_string(),
        })?;
        let count = doc.page_count();
        if count == 0 {
            return Err("The document has no pages.".into());
        }
        let (raw_sizes, sizes_exact) = doc.page_sizes_quick(&[0]);
        let sizes: Vec<Size> = raw_sizes.into_iter().map(sanitize_size).collect();
        let first_size = sizes[0];
        let p_scale = preview_scale(first_size);
        let key = TileKey::preview(doc.id(), 0, p_scale).with_layers(doc.layer_generation());
        let mut req = RenderRequest::page(0, key.scale());
        req.no_zoom = false;
        let bitmap = doc
            .render(&req, &CancelToken::new())
            .map_err(|_| "This page could not be drawn.".to_string())?;
        let solid = solid_bytes(&bitmap.data).map(|rgba| solid_color(Some(rgba)));
        let pixels = Pixels::from_rgba(bitmap.width, bitmap.height, bitmap.data);
        Ok(Self {
            doc,
            sizes: Arc::new(sizes),
            sizes_exact,
            initial_preview: Arc::new(InitialPreview { key, pixels, solid }),
        })
    }

    pub(crate) fn doc_id(&self) -> u64 {
        self.doc.id()
    }

    pub(crate) fn page_count(&self) -> usize {
        self.sizes.len()
    }
}

/// Single-column continuous vertical layout adapted from Darkline's `apps/desktop/src/layout.rs`.
#[derive(Clone, Default)]
struct PdfLayout {
    /// View points per PDF point, quantized to `TileKey`'s 1/256 device-pixel grid.
    zoom: f32,
    sizes: Arc<Vec<Size>>,
    tops: Vec<f32>,
    bottoms: Vec<f32>,
    lefts: Vec<f32>,
    width: f32,
    height: f32,
}

impl PdfLayout {
    fn compute(
        sizes: Arc<Vec<Size>>,
        zoom_mode: PdfZoomMode,
        custom_zoom: f32,
        ref_page: usize,
        viewport: [f32; 2],
        dpr: f32,
    ) -> Self {
        let dpr = dpr.clamp(0.5, 4.0);
        let vw = viewport[0].max(1.0);
        let vh = viewport[1].max(1.0);
        // Reserve 2 pt for the sheet's left/right hairline border so Fit Width never overflows.
        let avail_w = (vw - PAGE_PADDING * 2.0 - 2.0).max(160.0);
        let avail_h = (vh - PAGE_PADDING * 2.0 - 2.0).max(160.0);
        let ref_size = sizes
            .get(ref_page.min(sizes.len().saturating_sub(1)))
            .copied()
            .unwrap_or_else(|| Size::new(612.0, 792.0));
        let fit_w = avail_w / ref_size.w;
        let raw_zoom = match zoom_mode {
            PdfZoomMode::FitWidth => fit_w,
            PdfZoomMode::FitPage => fit_w.min(avail_h / ref_size.h),
            PdfZoomMode::Custom => fit_w * custom_zoom.clamp(MIN_ZOOM, MAX_ZOOM),
        };
        let zoom = (TileKey::quantize(raw_zoom * dpr) as f32 / 256.0 / dpr).max(0.05);
        let snap = |v: f32| (v * dpr).round() / dpr;

        let max_page_w = sizes.iter().map(|s| s.w * zoom).fold(0.0_f32, f32::max);
        let width = vw.max(max_page_w + PAGE_PADDING * 2.0);
        let len = sizes.len();
        let mut tops = Vec::with_capacity(len);
        let mut bottoms = Vec::with_capacity(len);
        let mut lefts = Vec::with_capacity(len);
        let mut y = PAGE_PADDING;
        for (idx, s) in sizes.iter().enumerate() {
            if idx > 0 {
                y += PAGE_GAP;
            }
            let top = snap(y);
            let ph = (s.h * zoom).max(1.0);
            let pw = (s.w * zoom).max(1.0);
            tops.push(top);
            bottoms.push(top + ph);
            lefts.push(snap(((width - pw) * 0.5).max(PAGE_PADDING)));
            y = top + ph;
        }
        let height = vh.max(y + PAGE_PADDING);
        Self {
            zoom,
            sizes,
            tops,
            bottoms,
            lefts,
            width,
            height,
        }
    }

    fn is_empty(&self) -> bool {
        self.sizes.is_empty()
    }

    fn page_rect(&self, i: usize) -> Rect {
        let s = self.sizes[i];
        Rect::from_xywh(
            self.lefts[i],
            self.tops[i],
            (s.w * self.zoom).max(1.0),
            (s.h * self.zoom).max(1.0),
        )
    }

    fn range(&self, y0: f32, y1: f32) -> Range<usize> {
        let first = self.bottoms.partition_point(|&b| b <= y0);
        let last = self.tops.partition_point(|&t| t < y1);
        first..last.max(first)
    }

    fn page_at(&self, y: f32) -> usize {
        if self.tops.is_empty() {
            return 0;
        }
        let i = self.tops.partition_point(|&t| t <= y).saturating_sub(1);
        if i + 1 < self.tops.len() && y > (self.bottoms[i] + self.tops[i + 1]) * 0.5 {
            i + 1
        } else {
            i
        }
    }

    fn to_page(&self, w: Point) -> (usize, Point) {
        let i = self.page_at(w.y);
        (
            i,
            Point::new(
                (w.x - self.lefts[i]) / self.zoom,
                (w.y - self.tops[i]) / self.zoom,
            ),
        )
    }
}

struct ShownTile {
    px: Option<Pixels>,
    solid: Color,
    provisional: bool,
    x: u32,
    y: u32,
    w: u32,
    h: u32,
    lent: Option<Arc<Tile>>,
}

struct ScrollShared {
    x_bits: AtomicU32,
    y_bits: AtomicU32,
    last_sync_x_bits: AtomicU32,
    last_sync_y_bits: AtomicU32,
    last_page: AtomicUsize,
    dirty: AtomicBool,
}

impl Default for ScrollShared {
    fn default() -> Self {
        Self {
            x_bits: AtomicU32::new(0.0_f32.to_bits()),
            y_bits: AtomicU32::new(0.0_f32.to_bits()),
            last_sync_x_bits: AtomicU32::new(0.0_f32.to_bits()),
            last_sync_y_bits: AtomicU32::new(0.0_f32.to_bits()),
            last_page: AtomicUsize::new(0),
            dirty: AtomicBool::new(false),
        }
    }
}

impl ScrollShared {
    fn pos(&self) -> [f32; 2] {
        [
            f32::from_bits(self.x_bits.load(Ordering::Acquire)),
            f32::from_bits(self.y_bits.load(Ordering::Acquire)),
        ]
    }

    fn set(&self, x: f32, y: f32) {
        self.x_bits.store(x.max(0.0).to_bits(), Ordering::Release);
        self.y_bits.store(y.max(0.0).to_bits(), Ordering::Release);
    }

    fn mark_synced(&self, x: f32, y: f32) {
        self.last_sync_x_bits.store(x.to_bits(), Ordering::Release);
        self.last_sync_y_bits.store(y.to_bits(), Ordering::Release);
        self.dirty.store(false, Ordering::Release);
    }
}

enum FindMsg {
    Page(u64, PageMatches),
    Done(u64, usize),
}

#[derive(Default)]
struct PdfSearch {
    generation: u64,
    query: String,
    cancel: CancelToken,
    rx: Option<mpsc::Receiver<FindMsg>>,
    done: bool,
    start_page: usize,
    pages: BTreeMap<usize, Vec<TextMatch>>,
    resolved: HashMap<usize, Vec<SearchHit>>,
    total_hits: usize,
    current: Option<(usize, usize)>,
}

impl PdfSearch {
    fn clear(&mut self) {
        self.cancel.cancel();
        self.generation = self.generation.wrapping_add(1);
        self.query.clear();
        self.rx = None;
        self.done = true;
        self.pages.clear();
        self.resolved.clear();
        self.total_hits = 0;
        self.current = None;
    }

    fn start(&mut self, doc: Document, query: String, start_page: usize, waker: Option<Waker>) {
        self.clear();
        let trimmed = query.trim();
        if trimmed.is_empty() {
            return;
        }
        let opts = SearchOptions {
            ignore_diacritics: true,
            ..Default::default()
        };
        let Ok(compiled) = Query::new(trimmed, opts) else {
            self.query = query;
            return;
        };
        self.query = query;
        self.done = false;
        self.start_page = start_page;
        let generation = self.generation;
        let cancel = CancelToken::new();
        self.cancel = cancel.clone();
        let (tx, rx) = mpsc::channel();
        self.rx = Some(rx);
        let req = FindRequest {
            start: start_page,
            order: SearchOrder::Forward,
            build_index: true,
            ..FindRequest::new(compiled)
        };
        let _ = std::thread::Builder::new()
            .name("cowork-pdf-find".into())
            .spawn(move || {
                let res = doc.find(&req, &cancel, |event| {
                    if let FindEvent::Page(pm) = event
                        && !pm.matches.is_empty()
                    {
                        if tx.send(FindMsg::Page(generation, pm)).is_err() {
                            return false;
                        }
                        if let Some(w) = waker.as_ref() {
                            w();
                        }
                    }
                    true
                });
                let total = res.map_or(0, |s| s.progress.hits);
                let _ = tx.send(FindMsg::Done(generation, total));
                if let Some(w) = waker.as_ref() {
                    w();
                }
            });
    }

    /// Drains pending results; returns `(changed, newly_selected_hit)`.
    fn drain(&mut self) -> (bool, Option<(usize, usize)>) {
        let Some(rx) = self.rx.as_ref() else {
            return (false, None);
        };
        let mut changed = false;
        let mut first_selected = None;
        let mut finished = false;
        for _ in 0..MAX_FIND_DRAIN_PER_POLL {
            match rx.try_recv() {
                Ok(FindMsg::Page(generation, pm)) if generation == self.generation => {
                    if !pm.matches.is_empty() {
                        let page = pm.page;
                        self.total_hits += pm.matches.len();
                        self.pages.insert(page, pm.matches);
                        self.resolved.remove(&page);
                        if self.current.is_none() {
                            self.current = Some((page, 0));
                            first_selected = Some((page, 0));
                        }
                        changed = true;
                    }
                }
                Ok(FindMsg::Done(generation, total)) if generation == self.generation => {
                    self.done = true;
                    if total > self.total_hits {
                        self.total_hits = total;
                    }
                    finished = true;
                    changed = true;
                    break;
                }
                Ok(_) => {}
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.done = true;
                    finished = true;
                    break;
                }
            }
        }
        if finished {
            self.rx = None;
        }
        (changed, first_selected)
    }

    fn resolved_count(&self) -> usize {
        self.pages.values().map(Vec::len).sum()
    }

    fn step(&mut self, forward: bool) -> Option<(usize, usize)> {
        if self.pages.is_empty() {
            return None;
        }
        let next = match self.current {
            Some((cur_page, cur_idx)) => {
                if forward {
                    let on_page = self.pages.get(&cur_page).map_or(0, Vec::len);
                    if cur_idx + 1 < on_page {
                        (cur_page, cur_idx + 1)
                    } else if let Some((&p, _)) = self.pages.range((cur_page + 1)..).next() {
                        (p, 0)
                    } else {
                        (*self.pages.keys().next()?, 0)
                    }
                } else if cur_idx > 0 {
                    (cur_page, cur_idx - 1)
                } else if let Some((&p, list)) = self.pages.range(..cur_page).next_back() {
                    (p, list.len().saturating_sub(1))
                } else {
                    let (&p, list) = self.pages.iter().next_back()?;
                    (p, list.len().saturating_sub(1))
                }
            }
            None => {
                if let Some((&p, _)) = self.pages.range(self.start_page..).next() {
                    (p, 0)
                } else {
                    (*self.pages.keys().next()?, 0)
                }
            }
        };
        self.current = Some(next);
        Some(next)
    }

    fn current_ordinal(&self) -> Option<usize> {
        let (target_page, target_idx) = self.current?;
        let mut ord = 1usize;
        for (&page, matches) in &self.pages {
            if page == target_page {
                return Some(ord + target_idx);
            }
            ord += matches.len();
        }
        None
    }

    fn ensure_resolved(&mut self, doc: &Document, page: usize) -> &[SearchHit] {
        if !self.resolved.contains_key(&page)
            && let Some(matches) = self.pages.get(&page)
            && let Ok(hits) = doc.resolve_matches(page, matches)
        {
            self.resolved.insert(page, hits);
        }
        self.resolved.get(&page).map_or(&[], Vec::as_slice)
    }

    fn status_label(&self) -> String {
        if self.query.trim().is_empty() {
            return String::new();
        }
        let total = self.total_hits.max(self.resolved_count());
        if total == 0 {
            if self.done {
                "0 / 0".into()
            } else {
                "…".into()
            }
        } else if let Some(ord) = self.current_ordinal() {
            if self.done {
                format!("{ord} / {total}")
            } else {
                format!("{ord} / {total}+")
            }
        } else if self.done {
            format!("{total}")
        } else {
            format!("{total}+")
        }
    }
}

struct PdfDocView {
    sizes: Arc<Vec<Size>>,
    sizes_rx: Option<mpsc::Receiver<Vec<Size>>>,
    current_page: usize,
    ref_page: usize,
    zoom_mode: PdfZoomMode,
    /// Relative to fit-width when `zoom_mode == PdfZoomMode::Custom`.
    zoom: f32,
    viewport: [f32; 2],
    dpr: f32,
    layout: PdfLayout,
    scroll: Arc<ScrollShared>,
    selection: Option<Selection>,
    selecting: bool,
    links_cache: HashMap<usize, Vec<PageLink>>,
    hover_link: Option<bool>,
    search: PdfSearch,
    initial_sync_done: bool,
    zoom_since: Option<(u32, Instant)>,
    zoom_hold_active: bool,
    sharp_scale: Option<u32>,
}

impl PdfDocView {
    fn new(preview: &PdfPreview, waker: Option<Waker>) -> Self {
        let sizes = Arc::clone(&preview.sizes);
        let sizes_rx = if preview.sizes_exact {
            None
        } else {
            let doc = preview.doc.clone();
            let (tx, rx) = mpsc::channel();
            let _ = std::thread::Builder::new()
                .name("cowork-pdf-sizes".into())
                .spawn(move || {
                    let exact: Vec<Size> =
                        doc.page_sizes().into_iter().map(sanitize_size).collect();
                    if tx.send(exact).is_ok()
                        && let Some(w) = waker.as_ref()
                    {
                        w();
                    }
                });
            Some(rx)
        };
        let layout = PdfLayout::compute(
            Arc::clone(&sizes),
            PdfZoomMode::FitWidth,
            1.0,
            0,
            DEFAULT_VIEWPORT,
            1.0,
        );
        Self {
            sizes,
            sizes_rx,
            current_page: 0,
            ref_page: 0,
            zoom_mode: PdfZoomMode::FitWidth,
            zoom: 1.0,
            viewport: DEFAULT_VIEWPORT,
            dpr: 1.0,
            layout,
            scroll: Arc::new(ScrollShared::default()),
            selection: None,
            selecting: false,
            links_cache: HashMap::new(),
            hover_link: None,
            search: PdfSearch::default(),
            initial_sync_done: false,
            zoom_since: None,
            zoom_hold_active: false,
            sharp_scale: None,
        }
    }

    fn relayout(&mut self) {
        self.layout = PdfLayout::compute(
            Arc::clone(&self.sizes),
            self.zoom_mode,
            self.zoom,
            self.ref_page,
            self.viewport,
            self.dpr,
        );
    }

    fn effective_zoom(&self) -> f32 {
        match self.zoom_mode {
            PdfZoomMode::FitWidth => 1.0,
            PdfZoomMode::FitPage => {
                let s = self
                    .sizes
                    .get(self.ref_page.min(self.sizes.len().saturating_sub(1)))
                    .copied()
                    .unwrap_or_else(|| Size::new(612.0, 792.0));
                let avail_w = (self.viewport[0] - PAGE_PADDING * 2.0 - 2.0).max(160.0);
                let avail_h = (self.viewport[1] - PAGE_PADDING * 2.0 - 2.0).max(160.0);
                let fit_w = avail_w / s.w;
                let fit_p = fit_w.min(avail_h / s.h);
                (fit_p / fit_w).clamp(MIN_ZOOM, MAX_ZOOM)
            }
            PdfZoomMode::Custom => self.zoom.clamp(MIN_ZOOM, MAX_ZOOM),
        }
    }

    fn zoom_label(&self) -> String {
        match self.zoom_mode {
            PdfZoomMode::FitWidth => "Fit".into(),
            PdfZoomMode::FitPage => "Page".into(),
            PdfZoomMode::Custom => format!("{}%", (self.zoom * 100.0).round() as i32),
        }
    }

    fn link_at(&mut self, doc: &Document, page: usize, pt: Point) -> Option<LinkTarget> {
        let links = self
            .links_cache
            .entry(page)
            .or_insert_with(|| doc.links(page));
        links.iter().find_map(|link| {
            let [x0, y0, x1, y1] = link.rect;
            (pt.x >= x0 && pt.x <= x1 && pt.y >= y0 && pt.y <= y1).then(|| link.target.clone())
        })
    }

    fn poll_sizes(&mut self) -> bool {
        let Some(rx) = self.sizes_rx.as_ref() else {
            return false;
        };
        match rx.try_recv() {
            Ok(exact) => {
                self.sizes_rx = None;
                if exact.len() == self.sizes.len() {
                    self.sizes = Arc::new(exact);
                    self.relayout();
                    return true;
                }
                false
            }
            Err(mpsc::TryRecvError::Empty) => false,
            Err(mpsc::TryRecvError::Disconnected) => {
                self.sizes_rx = None;
                false
            }
        }
    }
}

/// Ephemeral PDF viewer host stored once on `PreviewUiState`.
///
/// The background [`PageRenderer`] is constructed lazily on first PDF sync, so windows that never
/// open a PDF allocate zero worker threads or cache memory.
pub(crate) struct PdfViewerState {
    renderer: Option<Arc<PageRenderer>>,
    notify_has_waker: bool,
    landed: Arc<AtomicBool>,
    docs: HashMap<u64, PdfDocView>,
    tiles: HashMap<TileKey, ShownTile>,
    active_doc: Option<u64>,
    pub(crate) find_open: bool,
    pub(crate) find_edit: TextEdit,
    last_dpr: f32,
}

impl Default for PdfViewerState {
    fn default() -> Self {
        Self {
            renderer: None,
            notify_has_waker: false,
            landed: Arc::new(AtomicBool::new(false)),
            docs: HashMap::new(),
            tiles: HashMap::new(),
            active_doc: None,
            find_open: false,
            find_edit: TextEdit::default(),
            last_dpr: 1.0,
        }
    }
}

impl Drop for PdfViewerState {
    fn drop(&mut self) {
        for view in self.docs.values_mut() {
            view.search.cancel.cancel();
        }
        // Cancel in-flight tiles before `PageRenderer::drop` joins worker threads.
        if let Some(r) = self.renderer.as_ref() {
            r.want(Vec::new());
        }
    }
}

impl PdfViewerState {
    fn ensure_renderer(&mut self, waker: Option<&Waker>) -> Arc<PageRenderer> {
        let renderer = self
            .renderer
            .get_or_insert_with(|| Arc::new(PageRenderer::new(0, RENDER_BUDGET)));
        if waker.is_some() && !self.notify_has_waker {
            let landed = Arc::clone(&self.landed);
            let wake = waker.cloned();
            renderer.set_notify(move || {
                landed.store(true, Ordering::Release);
                if let Some(w) = wake.as_ref() {
                    w();
                }
            });
            self.notify_has_waker = true;
        } else if waker.is_none() && !self.notify_has_waker {
            let landed = Arc::clone(&self.landed);
            renderer.set_notify(move || {
                landed.store(true, Ordering::Release);
            });
        }
        Arc::clone(renderer)
    }

    pub(crate) fn close_find(&mut self) {
        self.find_open = false;
        self.find_edit.focused = false;
        self.find_edit.text.clear();
        for view in self.docs.values_mut() {
            view.search.clear();
        }
    }

    pub(crate) fn sync_active_path_changed(&mut self) {
        if self.find_open {
            self.close_find();
        }
    }

    fn give_back_tile(&self, renderer: &PageRenderer, key: TileKey, shown: ShownTile) {
        let Some(lent) = shown.lent.filter(|_| !shown.provisional) else {
            return;
        };
        let Some(view) = self.docs.get(&key.doc) else {
            return;
        };
        if matches!(key.kind, TileKind::Tile { .. })
            && TileKey::quantize(view.layout.zoom * view.dpr) != key.scale_q
        {
            return;
        }
        let data = shown
            .px
            .map_or_else(Vec::new, |px| px.replace(0, 0, Vec::new()));
        renderer.put(key, &lent, data);
    }

    fn prune_closed_docs(&mut self, live: &HashSet<u64>) {
        if self.docs.is_empty() {
            return;
        }
        let stale: Vec<u64> = self
            .docs
            .keys()
            .copied()
            .filter(|id| !live.contains(id))
            .collect();
        if stale.is_empty() {
            return;
        }
        for id in &stale {
            if let Some(mut view) = self.docs.remove(id) {
                view.search.clear();
            }
            self.tiles.retain(|k, _| k.doc != *id);
            if let Some(r) = self.renderer.as_ref() {
                r.forget(*id);
            }
            if self.active_doc == Some(*id) {
                self.active_doc = None;
            }
        }
        if self.docs.is_empty()
            && let Some(r) = self.renderer.as_ref()
        {
            r.want(Vec::new());
        }
    }

    fn sync_doc(&mut self, preview: &PdfPreview, waker: Option<&Waker>, tx: &mut Tx) -> bool {
        let doc_id = preview.doc.id();
        self.active_doc = Some(doc_id);
        let renderer = self.ensure_renderer(waker);
        let view = self
            .docs
            .entry(doc_id)
            .or_insert_with(|| PdfDocView::new(preview, waker.cloned()));
        view.initial_sync_done = true;

        let scroll = view.scroll.pos();
        let [vw, vh] = view.viewport;
        if vw <= 1.0 || vh <= 1.0 || view.layout.is_empty() {
            return false;
        }

        let focus_page = view.layout.page_at(scroll[1] + vh * 0.4);
        let mut changed = false;
        if view.current_page != focus_page {
            view.current_page = focus_page;
            changed = true;
        }
        view.scroll.last_page.store(focus_page, Ordering::Relaxed);
        view.scroll.mark_synced(scroll[0], scroll[1]);

        let dpr = view.dpr;
        let zoom = view.layout.zoom;
        let rs = zoom * dpr;
        let current_q = TileKey::quantize(rs);
        let layers = preview.doc.layer_generation();
        let half_tile = TILE as f32 / dpr * 0.5;
        let view_rect = Rect::from_xywh(scroll[0], scroll[1], vw, vh);
        let shown_rect = view_rect.inflate(half_tile, half_tile);
        let vis = view.layout.range(view_rect.y0, view_rect.y1);
        let near = view.layout.range(view_rect.y0 - vh, view_rect.y1 + vh);

        // Resolve search hit rectangles lazily for visible pages.
        for page in vis.clone() {
            if view.search.pages.contains_key(&page) && !view.search.resolved.contains_key(&page) {
                view.search.ensure_resolved(&preview.doc, page);
                changed = true;
            }
        }

        let mut jobs: Vec<TileJob> = Vec::new();
        let mut show: HashSet<TileKey> = HashSet::new();
        let make_job = |key: TileKey| TileJob {
            doc: preview.doc.clone(),
            key,
        };
        let has_initial_preview = |k: &TileKey| *k == preview.initial_preview.key;

        // 1. Previews of visible pages first (fast fallback beneath sharp tiles).
        for page in vis.clone() {
            let k = preview_key(doc_id, page, view.sizes[page], layers);
            if !has_initial_preview(&k) {
                jobs.push(make_job(k));
            }
            show.insert(k);
        }

        // 2. Sharp tiles covering the visible region + half-tile margin, ordered from center out.
        let mut tiles = Vec::new();
        for page in vis.clone() {
            tiles_in(
                (doc_id, layers),
                page,
                view.layout.page_rect(page),
                shown_rect,
                zoom,
                rs,
                &mut tiles,
            );
        }
        let center = view_rect.center();
        let dist2 = |k: &TileKey| {
            let TileKind::Tile { col, row } = k.kind else {
                return 0.0;
            };
            let r = view.layout.page_rect(k.page as usize);
            let px = TILE as f32 / dpr;
            let cx = r.x0 + (col as f32 + 0.5) * px;
            let cy = r.y0 + (row as f32 + 0.5) * px;
            (cx - center.x).powi(2) + (cy - center.y).powi(2)
        };
        tiles.sort_by(|a, b| dist2(a).total_cmp(&dist2(b)));
        for &k in &tiles {
            jobs.push(make_job(k));
            show.insert(k);
        }

        // 3. Previews one screen above and below, plus sharp tiles half a screen ahead.
        for page in near.clone() {
            if !vis.contains(&page) {
                let k = preview_key(doc_id, page, view.sizes[page], layers);
                if !has_initial_preview(&k) {
                    jobs.push(make_job(k));
                }
                show.insert(k);
            }
        }
        let ahead_rect = Rect::new(
            view_rect.x0,
            view_rect.y0 - vh * 0.5,
            view_rect.x1,
            view_rect.y1 + vh * 0.5,
        );
        let mut ahead = Vec::new();
        for page in view.layout.range(ahead_rect.y0, ahead_rect.y1) {
            tiles_in(
                (doc_id, layers),
                page,
                view.layout.page_rect(page),
                ahead_rect,
                zoom,
                rs,
                &mut ahead,
            );
        }
        jobs.extend(
            ahead
                .into_iter()
                .filter(|k| !show.contains(k))
                .map(make_job),
        );

        // Skip re-rendering tiles already held by the view (taken out of the renderer cache).
        jobs.retain(|j| !self.tiles.get(&j.key).is_some_and(|sh| sh.lent.is_some()));
        renderer.want(jobs);

        let now = Instant::now();
        let since = match view.zoom_since {
            Some((q, at)) if q == current_q => at,
            _ => {
                view.zoom_since = Some((current_q, now));
                now
            }
        };
        let on_screen = |k: &TileKey, layout: &PdfLayout| -> bool {
            let r = layout.page_rect(k.page as usize);
            match k.kind {
                TileKind::Tile { col, row } => {
                    let px = TILE as f32 / dpr;
                    let x0 = r.x0 + col as f32 * px;
                    let y0 = r.y0 + row as f32 * px;
                    Rect::new(x0, y0, x0 + px, y0 + px).intersects(&view_rect)
                }
                TileKind::Preview => r.intersects(&view_rect),
            }
        };
        let missing_tiles: HashSet<u32> = tiles
            .iter()
            .filter(|k| {
                on_screen(k, &view.layout) && !self.tiles.contains_key(k) && !renderer.has(k)
            })
            .map(|k| k.page)
            .collect();
        let held: HashSet<u32> = if since.elapsed() >= ZOOM_HOLD {
            HashSet::new()
        } else {
            let mut h = HashSet::new();
            for page in vis.clone() {
                let p = page as u32;
                let has_old = self.tiles.keys().any(|k| {
                    k.doc == doc_id
                        && k.page == p
                        && matches!(k.kind, TileKind::Tile { .. })
                        && k.scale_q != current_q
                });
                let all_new_ready = tiles
                    .iter()
                    .filter(|k| k.page == p && on_screen(k, &view.layout))
                    .all(|k| {
                        self.tiles.get(k).is_some_and(|sh| !sh.provisional)
                            || renderer.get(k).is_some_and(|t| !t.provisional())
                    });
                if has_old && !all_new_ready {
                    h.insert(p);
                }
            }
            if !h.is_empty() {
                tx.wake_after(ZOOM_HOLD.saturating_sub(since.elapsed()));
            }
            h
        };
        view.zoom_hold_active = !held.is_empty();

        for &k in &show {
            let stale = self.tiles.get(&k).is_some_and(|sh| sh.provisional);
            if !(stale || !self.tiles.contains_key(&k)) {
                continue;
            }
            if !on_screen(&k, &view.layout) {
                continue;
            }
            let want_now = match k.kind {
                TileKind::Preview => missing_tiles.contains(&k.page) && !has_initial_preview(&k),
                TileKind::Tile { .. } => !held.contains(&k.page),
            };
            if !want_now {
                continue;
            }
            let Some(t) = renderer.get(&k) else {
                continue;
            };
            if stale && t.provisional() {
                continue;
            }
            let (t, moved) = if t.provisional() {
                (t, None)
            } else {
                drop(t);
                let Some(mut own) = renderer.take(&k) else {
                    continue;
                };
                let data = std::mem::take(&mut own.bitmap.data);
                (Arc::new(own), Some(data))
            };
            let lent = moved.is_some().then(|| Arc::clone(&t));
            let solid = solid_color(t.solid);
            let px = if t.solid.is_some() {
                None
            } else {
                let handle = Pixels::new();
                handle.set(
                    t.bitmap.width,
                    t.bitmap.height,
                    moved.unwrap_or_else(|| t.bitmap.data.clone()),
                );
                Some(handle)
            };
            self.tiles.insert(
                k,
                ShownTile {
                    px,
                    solid,
                    provisional: t.provisional(),
                    x: t.x,
                    y: t.y,
                    w: t.bitmap.width,
                    h: t.bitmap.height,
                    lent,
                },
            );
            changed = true;
        }

        let sharp_now = tiles.iter().any(|k| on_screen(k, &view.layout))
            && tiles
                .iter()
                .filter(|k| on_screen(k, &view.layout))
                .all(|k| self.tiles.get(k).is_some_and(|sh| !sh.provisional));
        if sharp_now && view.sharp_scale != Some(current_q) {
            view.sharp_scale = Some(current_q);
            renderer.forget_other_scales(doc_id, &[current_q]);
        }

        let incomplete: HashSet<u32> = tiles
            .iter()
            .filter(|k| !self.tiles.contains_key(k))
            .map(|k| k.page)
            .collect();
        let gone: Vec<(TileKey, ShownTile)> = self
            .tiles
            .extract_if(|k, _| {
                if k.doc != doc_id {
                    return true;
                }
                !(show.contains(k)
                    || (matches!(k.kind, TileKind::Tile { .. })
                        && k.scale_q != current_q
                        && vis.contains(&(k.page as usize))
                        && incomplete.contains(&k.page)))
            })
            .collect();
        if !gone.is_empty() {
            changed = true;
            for (k, sh) in gone {
                self.give_back_tile(&renderer, k, sh);
            }
        }

        changed
    }
}

fn tiles_in(
    (doc, layers): (u64, u64),
    page: usize,
    page_rect: Rect,
    view: Rect,
    zoom: f32,
    rs: f32,
    out: &mut Vec<TileKey>,
) {
    let r = page_rect.intersect(&view);
    if r.is_empty() {
        return;
    }
    let k = rs / zoom;
    let fw = (page_rect.width() * k).ceil();
    let fh = (page_rect.height() * k).ceil();
    let t = TILE as f32;
    let c0 = (((r.x0 - page_rect.x0) * k) / t).floor().max(0.0) as u32;
    let c1 = (((r.x1 - page_rect.x0) * k).min(fw) / t).ceil() as u32;
    let r0 = (((r.y0 - page_rect.y0) * k) / t).floor().max(0.0) as u32;
    let r1 = (((r.y1 - page_rect.y0) * k).min(fh) / t).ceil() as u32;
    for row in r0..r1 {
        for col in c0..c1 {
            out.push(TileKey::tile(doc, page, rs, col, row).with_layers(layers));
        }
    }
}

fn waker_for(s: &AppState) -> Option<Waker> {
    s.services
        .poll_waker
        .as_ref()
        .or(s.services.waker.as_ref())
        .cloned()
}

fn active_pdf_preview(s: &AppState) -> Option<PdfPreview> {
    if let Some(PreviewImage::Pdf(pdf)) = s
        .active_file_preview
        .as_ref()
        .and_then(|p| p.image.as_ref())
    {
        return Some(pdf.clone());
    }
    if let Some(crate::views::shell::side_tabs::SideTab::File { path, .. }) =
        &s.shell_ui.active_side_tab
        && let Some(PreviewImage::Pdf(pdf)) = s
            .shell_ui
            .open_file_previews
            .get(path)
            .and_then(|p| p.image.as_ref())
    {
        return Some(pdf.clone());
    }
    None
}

fn find_pdf_by_id(s: &AppState, doc_id: u64) -> Option<PdfPreview> {
    if let Some(PreviewImage::Pdf(pdf)) = s
        .active_file_preview
        .as_ref()
        .and_then(|p| p.image.as_ref())
        && pdf.doc_id() == doc_id
    {
        return Some(pdf.clone());
    }
    s.shell_ui.open_file_previews.values().find_map(|p| {
        if let Some(PreviewImage::Pdf(pdf)) = &p.image
            && pdf.doc_id() == doc_id
        {
            Some(pdf.clone())
        } else {
            None
        }
    })
}

fn live_pdf_ids(s: &AppState) -> HashSet<u64> {
    let mut ids = HashSet::new();
    if let Some(PreviewImage::Pdf(pdf)) = s
        .active_file_preview
        .as_ref()
        .and_then(|p| p.image.as_ref())
    {
        ids.insert(pdf.doc_id());
    }
    for preview in s.shell_ui.open_file_previews.values() {
        if let Some(PreviewImage::Pdf(pdf)) = &preview.image {
            ids.insert(pdf.doc_id());
        }
    }
    ids
}

/// Synchronizes ephemeral PDF view entries with open previews: prunes closed documents (freeing
/// their cached tiles and cancelling searches) and ensures the active PDF has a `PdfDocView`
/// ready before its first frame without spawning `PageRenderer` until layout or poll runs.
pub(crate) fn sync_open(s: &mut AppState) {
    if !s.preview_ui.pdf.docs.is_empty() {
        let live = live_pdf_ids(s);
        s.preview_ui.pdf.prune_closed_docs(&live);
    }
    if let Some(preview) = active_pdf_preview(s) {
        ensure_view_mut(s, &preview);
    }
}

/// Drains newly landed Darkline tiles, background page sizes, scroll syncs, and search hits.
/// Returns `true` only when visible PDF state changed (zero commits when idle).
pub(crate) fn poll(s: &mut AppState, tx: &mut Tx) -> bool {
    let active = active_pdf_preview(s);
    if active.is_none()
        && s.preview_ui.pdf.docs.is_empty()
        && !s.preview_ui.pdf.landed.load(Ordering::Acquire)
    {
        return false;
    }
    let live = live_pdf_ids(s);
    s.preview_ui.pdf.prune_closed_docs(&live);
    let Some(preview) = active else {
        s.preview_ui.pdf.landed.store(false, Ordering::Release);
        return false;
    };
    let doc_id = preview.doc_id();
    let dpr = tx.scale().clamp(0.5, 4.0);
    let waker = waker_for(s);
    let landed = s.preview_ui.pdf.landed.swap(false, Ordering::AcqRel);
    let mut changed = false;
    let mut jump_to_hit = None;
    let mut needs_sync = landed || s.preview_ui.pdf.active_doc != Some(doc_id);

    if let Some(view) = s.preview_ui.pdf.docs.get_mut(&doc_id) {
        if view.poll_sizes() {
            changed = true;
            needs_sync = true;
        }
        if (view.dpr - dpr).abs() > 0.001 {
            view.dpr = dpr;
            view.relayout();
            changed = true;
            needs_sync = true;
        }
        if view.scroll.dirty.load(Ordering::Acquire) || !view.initial_sync_done {
            needs_sync = true;
        }
        let (search_changed, first_hit) = view.search.drain();
        if search_changed {
            changed = true;
            needs_sync = true;
        }
        jump_to_hit = first_hit;
        // Release zoom-hold once its timer elapses even if no new tile just landed.
        if view.zoom_hold_active
            && view
                .zoom_since
                .is_none_or(|(_, at)| at.elapsed() >= ZOOM_HOLD)
        {
            needs_sync = true;
        }
    } else {
        needs_sync = true;
    }
    s.preview_ui.pdf.last_dpr = dpr;

    if let Some((page, idx)) = jump_to_hit {
        scroll_to_search_hit(s, &preview, page, idx, tx);
        changed = true;
    } else if needs_sync {
        changed |= s.preview_ui.pdf.sync_doc(&preview, waker.as_ref(), tx);
    }
    changed
}

fn ensure_view_mut<'a>(s: &'a mut AppState, preview: &PdfPreview) -> &'a mut PdfDocView {
    let dpr = s.preview_ui.pdf.last_dpr;
    let waker = waker_for(s);
    s.preview_ui
        .pdf
        .docs
        .entry(preview.doc_id())
        .or_insert_with(|| {
            let mut v = PdfDocView::new(preview, waker);
            v.dpr = dpr;
            v.relayout();
            v
        })
}

fn scroll_to_search_hit(
    s: &mut AppState,
    preview: &PdfPreview,
    page: usize,
    hit_idx: usize,
    tx: &mut Tx,
) {
    let top_pt = {
        let view = ensure_view_mut(s, preview);
        let hits = view.search.ensure_resolved(&preview.doc, page);
        hits.get(hit_idx)
            .and_then(|h| h.rects.first())
            .map(|r| r.y0)
    };
    let offset_top = top_pt.map(|y| {
        let vh = s
            .preview_ui
            .pdf
            .docs
            .get(&preview.doc_id())
            .map_or(DEFAULT_VIEWPORT[1], |v| v.viewport[1]);
        let zoom = s
            .preview_ui
            .pdf
            .docs
            .get(&preview.doc_id())
            .map_or(1.0, |v| v.layout.zoom);
        (y - (vh * 0.35) / zoom).max(0.0)
    });
    jump_to_page(s, preview.doc_id(), page, offset_top, tx);
}

fn jump_to_page(s: &mut AppState, doc_id: u64, target: usize, top_pt: Option<f32>, tx: &mut Tx) {
    let Some(preview) = find_pdf_by_id(s, doc_id) else {
        return;
    };
    let waker = waker_for(s);
    let target_y = {
        let view = ensure_view_mut(s, &preview);
        let clamped = target.min(view.sizes.len().saturating_sub(1));
        view.current_page = clamped;
        let base_y = view
            .layout
            .tops
            .get(clamped)
            .copied()
            .unwrap_or(PAGE_PADDING);
        let extra = top_pt.map_or(0.0, |pt| pt.max(0.0) * view.layout.zoom);
        let y = if top_pt.is_some() {
            (base_y + extra - PAGE_PADDING * 0.5).max(0.0)
        } else {
            (base_y - PAGE_PADDING).max(0.0)
        };
        let x = view.scroll.pos()[0];
        view.scroll.set(x, y);
        view.scroll.last_page.store(clamped, Ordering::Relaxed);
        y
    };
    s.preview_ui.pdf.sync_doc(&preview, waker.as_ref(), tx);
    tx.scroll_to_y(scroll_key(doc_id), target_y);
}

fn apply_zoom_change(
    s: &mut AppState,
    doc_id: u64,
    next_mode: PdfZoomMode,
    next_zoom: f32,
    tx: &mut Tx,
) {
    let Some(preview) = find_pdf_by_id(s, doc_id) else {
        return;
    };
    let waker = waker_for(s);
    let dpr = tx.scale().clamp(0.5, 4.0);
    s.preview_ui.pdf.last_dpr = dpr;
    let scroll_y_after = {
        let view = ensure_view_mut(s, &preview);
        view.dpr = dpr;
        let old_scroll_y = view.scroll.pos()[1];
        let anchor_page = view.layout.page_at(old_scroll_y + view.viewport[1] * 0.4);
        let old_rect = view.layout.page_rect(anchor_page);
        let frac = ((old_scroll_y - (old_rect.y0 - PAGE_PADDING)) / old_rect.height().max(1.0))
            .clamp(0.0, 1.0);

        view.zoom_mode = next_mode;
        view.zoom = next_zoom.clamp(MIN_ZOOM, MAX_ZOOM);
        view.ref_page = anchor_page;
        view.relayout();

        let new_rect = view.layout.page_rect(anchor_page);
        let new_y = ((new_rect.y0 - PAGE_PADDING) + frac * new_rect.height()).max(0.0);
        view.scroll.set(0.0, new_y);
        view.current_page = anchor_page;
        view.scroll.last_page.store(anchor_page, Ordering::Relaxed);
        new_y
    };
    s.preview_ui.pdf.sync_doc(&preview, waker.as_ref(), tx);
    tx.scroll_to_instant(scroll_key(doc_id), 0.0, scroll_y_after);
}

fn step_zoom(s: &mut AppState, doc_id: u64, dir: i32, tx: &mut Tx) {
    let Some(preview) = find_pdf_by_id(s, doc_id) else {
        return;
    };
    let cur = ensure_view_mut(s, &preview).effective_zoom();
    let next = if dir > 0 {
        ZOOM_STEPS
            .iter()
            .copied()
            .find(|&z| z > cur + 0.01)
            .unwrap_or(MAX_ZOOM)
    } else {
        ZOOM_STEPS
            .iter()
            .rev()
            .copied()
            .find(|&z| z < cur - 0.01)
            .unwrap_or(MIN_ZOOM)
    };
    apply_zoom_change(s, doc_id, PdfZoomMode::Custom, next, tx);
}

fn toggle_fit_mode(s: &mut AppState, doc_id: u64, tx: &mut Tx) {
    let Some(preview) = find_pdf_by_id(s, doc_id) else {
        return;
    };
    let mode = ensure_view_mut(s, &preview).zoom_mode;
    let next = match mode {
        PdfZoomMode::FitWidth => PdfZoomMode::FitPage,
        PdfZoomMode::FitPage | PdfZoomMode::Custom => PdfZoomMode::FitWidth,
    };
    apply_zoom_change(s, doc_id, next, 1.0, tx);
}

fn handle_magnify(s: &mut AppState, doc_id: u64, delta: f32, tx: &mut Tx) -> bool {
    let Some(preview) = find_pdf_by_id(s, doc_id) else {
        return false;
    };
    if !delta.is_finite() || delta.abs() < f32::EPSILON {
        return true;
    }
    let cur = ensure_view_mut(s, &preview).effective_zoom();
    let factor = (1.0 + delta).clamp(0.5, 2.0);
    let next = (cur * factor).clamp(MIN_ZOOM, MAX_ZOOM);
    if (next - cur).abs() > 0.005 {
        apply_zoom_change(s, doc_id, PdfZoomMode::Custom, next, tx);
    } else {
        tx.live_only();
    }
    true
}

fn handle_drag(s: &mut AppState, doc_id: u64, d: &mut Drag, tx: &mut Tx) {
    let Some(preview) = find_pdf_by_id(s, doc_id) else {
        return;
    };
    let doc = preview.doc.clone();
    let (layout, was_selecting) = {
        let view = ensure_view_mut(s, &preview);
        (view.layout.clone(), view.selecting)
    };
    if layout.is_empty() {
        return;
    }
    let world_pt = Point::new(d.x, d.y);
    let (page, pt) = layout.to_page(world_pt);
    let page_rect = layout
        .page_rect(page)
        .inflate(SELECT_HIT_SLACK, SELECT_HIT_SLACK);

    match d.phase {
        Phase::Down => {
            tx.focus(scroll_key(doc_id), false);
            if !page_rect.contains(world_pt) {
                let view = ensure_view_mut(s, &preview);
                let had = view.selection.take().is_some();
                view.selecting = false;
                if !had {
                    tx.live_only();
                }
                return;
            }
            let Ok(tp) = doc.text_page(page) else {
                let view = ensure_view_mut(s, &preview);
                view.selection = None;
                view.selecting = true;
                return;
            };
            let g = match d.clicks {
                0 | 1 => Granularity::Char,
                2 => Granularity::Word,
                _ => Granularity::Line,
            };
            let at = if g == Granularity::Char {
                Some(tp.caret_at(pt))
            } else {
                tp.char_near(pt)
            };
            let view = ensure_view_mut(s, &preview);
            view.selecting = true;
            view.selection = at.map(|i| Selection::start(&tp, i, g));
        }
        Phase::Move => {
            if !was_selecting {
                tx.live_only();
                return;
            }
            let Ok(tp) = doc.text_page(page) else {
                tx.live_only();
                return;
            };
            let caret = tp.caret_at(pt);
            let view = ensure_view_mut(s, &preview);
            if let Some(sel) = &mut view.selection {
                let prev = *sel;
                sel.extend(&tp, caret);
                if *sel == prev {
                    tx.live_only();
                }
            } else {
                tx.live_only();
            }
        }
        Phase::Up => {
            let (clicked_empty, selection) = {
                let view = ensure_view_mut(s, &preview);
                view.selecting = false;
                let empty = view.selection.is_none_or(|sel| sel.is_empty());
                if empty {
                    view.selection = None;
                }
                (empty, view.selection)
            };
            if clicked_empty && d.clicks <= 1 && page_rect.contains(world_pt) {
                let target = ensure_view_mut(s, &preview).link_at(&doc, page, pt);
                if let Some(target) = target {
                    follow_link(s, doc_id, target, tx);
                    return;
                }
            }
            if let Some(sel) = selection
                && !sel.is_empty()
            {
                tx.offer_primary_selection(move |_: &AppState| {
                    doc.selection_text(&sel).unwrap_or_default()
                });
            }
        }
    }
}

fn follow_link(s: &mut AppState, doc_id: u64, target: LinkTarget, tx: &mut Tx) {
    match target {
        LinkTarget::Page { page, top } => jump_to_page(s, doc_id, page, top, tx),
        LinkTarget::Uri(uri) if uri.starts_with("https://") || uri.starts_with("http://") => {
            s.dispatch(Action::Shell(ShellAction::RequestExternalUrl(uri)));
        }
        LinkTarget::Named(action) => {
            let Some(preview) = find_pdf_by_id(s, doc_id) else {
                return;
            };
            let count = preview.page_count();
            let cur = ensure_view_mut(s, &preview).current_page;
            match action {
                NamedAction::NextPage => jump_to_page(s, doc_id, cur + 1, None, tx),
                NamedAction::PrevPage => {
                    jump_to_page(s, doc_id, cur.saturating_sub(1), None, tx);
                }
                NamedAction::FirstPage => jump_to_page(s, doc_id, 0, None, tx),
                NamedAction::LastPage => {
                    jump_to_page(s, doc_id, count.saturating_sub(1), None, tx);
                }
                _ => {}
            }
        }
        _ => {}
    }
}

fn handle_hover(s: &mut AppState, doc_id: u64, p: PointerEvent, tx: &mut Tx) {
    let Some(preview) = find_pdf_by_id(s, doc_id) else {
        tx.live_only();
        return;
    };
    let doc = preview.doc.clone();
    let view = ensure_view_mut(s, &preview);
    if view.layout.is_empty() {
        tx.live_only();
        return;
    }
    let world_pt = Point::new(p.x, p.y);
    let (page, pt) = view.layout.to_page(world_pt);
    let over_link = if view.layout.page_rect(page).contains(world_pt) {
        view.link_at(&doc, page, pt).is_some_and(|t| {
            matches!(
                t,
                LinkTarget::Page { .. }
                    | LinkTarget::Named(
                        NamedAction::NextPage
                            | NamedAction::PrevPage
                            | NamedAction::FirstPage
                            | NamedAction::LastPage
                    )
            ) || matches!(&t, LinkTarget::Uri(u) if u.starts_with("https://") || u.starts_with("http://"))
        })
    } else {
        false
    };
    if view.hover_link != Some(over_link) {
        view.hover_link = Some(over_link);
    } else {
        tx.live_only();
    }
}

fn open_find(s: &mut AppState, doc_id: u64) {
    s.preview_ui.pdf.find_open = true;
    s.preview_ui.pdf.find_edit.focused = true;
    if let Some(preview) = find_pdf_by_id(s, doc_id) {
        let query = s.preview_ui.pdf.find_edit.text.clone();
        if !query.trim().is_empty() {
            let waker = waker_for(s);
            let doc = preview.doc.clone();
            let view = ensure_view_mut(s, &preview);
            if view.search.query != query {
                let start = view.current_page;
                view.search.start(doc, query, start, waker);
            }
        }
    }
}

fn update_find_query(s: &mut AppState, doc_id: u64) {
    let query = s.preview_ui.pdf.find_edit.text.clone();
    let Some(preview) = find_pdf_by_id(s, doc_id) else {
        return;
    };
    let waker = waker_for(s);
    let doc = preview.doc.clone();
    let view = ensure_view_mut(s, &preview);
    let start = view.current_page;
    view.search.start(doc, query, start, waker);
}

fn step_find(s: &mut AppState, doc_id: u64, forward: bool, tx: &mut Tx) {
    let Some(preview) = find_pdf_by_id(s, doc_id) else {
        return;
    };
    let next = ensure_view_mut(s, &preview).search.step(forward);
    if let Some((page, idx)) = next {
        scroll_to_search_hit(s, &preview, page, idx, tx);
    }
}

fn scale_rect(r: &Rect, zoom: f32) -> Rect {
    Rect::new(r.x0 * zoom, r.y0 * zoom, r.x1 * zoom, r.y1 * zoom)
}

fn paint_shown(el: El, shown: &ShownTile) -> El {
    match &shown.px {
        Some(px) => el.pixels(px),
        None => el.fill(shown.solid),
    }
}

pub(crate) fn pdf_view(s: &AppState, pdf: &PdfPreview, k: &Kit, t: &ThemeTokens) -> El {
    let doc_id = pdf.doc_id();
    let count = pdf.page_count();
    let layers = pdf.doc.layer_generation();
    let view = s.preview_ui.pdf.docs.get(&doc_id);
    let (
        current,
        eff_zoom,
        zoom_label,
        layout,
        scroll_pos,
        viewport,
        dpr,
        over_link,
        find_status,
        has_hits,
    ) = if let Some(v) = view {
        (
            v.current_page.min(count.saturating_sub(1)),
            v.effective_zoom(),
            v.zoom_label(),
            v.layout.clone(),
            v.scroll.pos(),
            v.viewport,
            v.dpr,
            v.hover_link.unwrap_or(false),
            v.search.status_label(),
            v.search.resolved_count() > 0,
        )
    } else {
        let layout = PdfLayout::compute(
            Arc::clone(&pdf.sizes),
            PdfZoomMode::FitWidth,
            1.0,
            0,
            DEFAULT_VIEWPORT,
            1.0,
        );
        (
            0,
            1.0,
            "Fit".to_string(),
            layout,
            [0.0, 0.0],
            DEFAULT_VIEWPORT,
            1.0,
            false,
            String::new(),
            false,
        )
    };
    let find_open = s.preview_ui.pdf.find_open;
    let zoom_reset_btn = k.interactive_with(
        row()
            .key("pdf-zoom")
            .role("button")
            .label(format!("Zoom {zoom_label}, click to change fit mode"))
            .help("Toggle fit width / fit page (⌘0)")
            .focusable(true)
            .h(26.0)
            .min_w(44.0)
            .px(8.0)
            .center()
            .radius(layout::RADIUS_SM)
            .on_press(move |s: &mut AppState, tx: &mut Tx| toggle_fit_mode(s, doc_id, tx))
            .child(text(zoom_label).font(t.label).color(t.text_base)),
        t.hover,
        t.pressed,
    );

    let toolbar = row()
        .key("pdf-toolbar")
        .w_full()
        .h(TOOLBAR_HEIGHT)
        .px(8.0)
        .gap(2.0)
        .center_y()
        .fill(t.panel_bg)
        .child(
            ToolbarButton::new(&shell_icons::ARROW_LEFT, "Previous page")
                .muted(true)
                .disabled(current == 0)
                .on_click_tx(move |s, tx| {
                    jump_to_page(s, doc_id, current.saturating_sub(1), None, tx);
                })
                .build(k, t)
                .key("pdf-previous"),
        )
        .child(
            el().key("pdf-page-counter").min_w(48.0).center().child(
                text(format!("{} / {count}", current + 1))
                    .font(t.label)
                    .color(t.text_muted),
            ),
        )
        .child(
            ToolbarButton::new(&shell_icons::ARROW_RIGHT, "Next page")
                .muted(true)
                .disabled(current + 1 >= count)
                .on_click_tx(move |s, tx| jump_to_page(s, doc_id, current + 1, None, tx))
                .build(k, t)
                .key("pdf-next"),
        )
        .child(el().grow(1.0))
        .child(
            ToolbarButton::new(&base_icons::SEARCH, "Find in document")
                .muted(true)
                .shortcut("cmd+f")
                .toggled(find_open)
                .on_click_tx(move |s, tx| {
                    if s.preview_ui.pdf.find_open {
                        s.preview_ui.pdf.close_find();
                        tx.focus(scroll_key(doc_id), false);
                    } else {
                        open_find(s, doc_id);
                    }
                })
                .build(k, t)
                .key("pdf-find-toggle"),
        )
        .child(
            ToolbarButton::new(&shell_icons::ZOOM_OUT, "Zoom out")
                .muted(true)
                .shortcut("cmd+-")
                .disabled(eff_zoom <= MIN_ZOOM + 0.01)
                .on_click_tx(move |s, tx| step_zoom(s, doc_id, -1, tx))
                .build(k, t)
                .key("pdf-zoom-out"),
        )
        .child(zoom_reset_btn)
        .child(
            ToolbarButton::new(&shell_icons::ZOOM_IN, "Zoom in")
                .muted(true)
                .shortcut("cmd+=")
                .disabled(eff_zoom >= MAX_ZOOM - 0.01)
                .on_click_tx(move |s, tx| step_zoom(s, doc_id, 1, tx))
                .build(k, t)
                .key("pdf-zoom-in"),
        );

    let shadows = composer_shadows(t);
    let current_q = TileKey::quantize(layout.zoom * dpr);
    let mounted = layout.range(
        (scroll_pos[1] - MOUNT_OVERSCAN).max(0.0),
        scroll_pos[1] + viewport[1] + MOUNT_OVERSCAN,
    );
    let hit_color = t.warning.alpha(0.35);
    let current_hit_color = t.accent.alpha(0.45);
    let selection_color = t.accent.alpha(0.26);

    let mut world = el()
        .key(format!("pdf-pages-{doc_id}"))
        .w(layout.width)
        .h(layout.height)
        .cursor(if over_link {
            Cursor::Pointer
        } else {
            Cursor::Text
        })
        .transition(rune::Transition::none())
        .instant_changes()
        .on_drag(move |s: &mut AppState, d: &mut Drag, tx: &mut Tx| {
            handle_drag(s, doc_id, d, tx);
        })
        .on_pointer_move_local(move |s: &mut AppState, p: PointerEvent, tx: &mut Tx| {
            handle_hover(s, doc_id, p, tx);
        });

    for page_idx in mounted {
        let r = layout.page_rect(page_idx);
        let z = layout.zoom;
        let mut sheet = el()
            .key(format!("pdf-page-{page_idx}"))
            .absolute(r.x0, r.y0)
            .size(r.width(), r.height())
            .fill(Color::WHITE)
            .outline(1.0, 0.0, t.border_muted)
            .clip_rounded(2.0)
            .radius(2.0)
            .transition(rune::Transition::none())
            .role("image")
            .label(format!("PDF page {} of {count}", page_idx + 1));
        for sh in shadows {
            sheet = sheet.shadow(sh.y, sh.blur, sh.color);
        }

        let pk = preview_key(doc_id, page_idx, layout.sizes[page_idx], layers);
        if let Some(shown) = s.preview_ui.pdf.tiles.get(&pk) {
            sheet = sheet.child(paint_shown(
                el().key("preview")
                    .absolute(0.0, 0.0)
                    .size(r.width(), r.height()),
                shown,
            ));
        } else if page_idx == 0 && pk == pdf.initial_preview.key {
            let base = el()
                .key("preview-initial")
                .absolute(0.0, 0.0)
                .size(r.width(), r.height());
            sheet = sheet.child(match pdf.initial_preview.solid {
                Some(color) => base.fill(color),
                None => base.pixels(&pdf.initial_preview.pixels),
            });
        } else if s
            .preview_ui
            .pdf
            .renderer
            .as_ref()
            .is_some_and(|renderer| renderer.failed(&pk))
        {
            sheet = sheet.center().padding(16.0).child(
                text("This page could not be drawn.")
                    .font(t.caption)
                    .color(t.danger)
                    .wrap()
                    .center(),
            );
        }

        let mut page_tiles: Vec<(&TileKey, &ShownTile)> = s
            .preview_ui
            .pdf
            .tiles
            .iter()
            .filter(|(tk, _)| {
                tk.doc == doc_id
                    && tk.page as usize == page_idx
                    && matches!(tk.kind, TileKind::Tile { .. })
            })
            .collect();
        page_tiles.sort_by_key(|(tk, _)| {
            (
                tk.scale_q == current_q,
                match tk.kind {
                    TileKind::Tile { col, row } => (row, col),
                    TileKind::Preview => (0, 0),
                },
            )
        });
        for (tk, shown) in page_tiles {
            let TileKind::Tile { col, row } = tk.kind else {
                continue;
            };
            let ratio = z / tk.scale();
            let tile_el = el()
                .key(format!("t-{}-{col}-{row}", tk.scale_q))
                .absolute(shown.x as f32 * ratio, shown.y as f32 * ratio)
                .size(shown.w as f32 * ratio, shown.h as f32 * ratio);
            sheet = sheet.child(paint_shown(tile_el, shown));
        }

        if let Some(v) = view {
            if let Some(hits) = v.search.resolved.get(&page_idx) {
                for (hit_idx, hit) in hits.iter().enumerate() {
                    let is_current = v.search.current == Some((page_idx, hit_idx));
                    let fill = if is_current {
                        current_hit_color
                    } else {
                        hit_color
                    };
                    for (ri, hr) in hit.rects.iter().enumerate() {
                        let sr = scale_rect(hr, z);
                        let mut mark = el()
                            .key(format!("hit-{hit_idx}-{ri}"))
                            .absolute(sr.x0 - 1.0, sr.y0 - 1.0)
                            .size(sr.width() + 2.0, sr.height() + 2.0)
                            .fill(fill)
                            .radius(2.0);
                        if is_current {
                            mark = mark.outline(1.0, 0.0, t.accent);
                        }
                        sheet = sheet.child(mark);
                    }
                }
            }
            if let Some(sel) = v.selection
                && let Ok(tp) = pdf.doc.text_page(page_idx)
                && let Some(range) = sel.page_range(page_idx, tp.chars.len())
            {
                for (ri, sr) in tp.range_rects(range).into_iter().enumerate() {
                    let sr = scale_rect(&sr, z);
                    sheet = sheet.child(
                        el().key(format!("sel-{ri}"))
                            .absolute(sr.x0, sr.y0)
                            .size(sr.width(), sr.height())
                            .fill(selection_color),
                    );
                }
            }
        }

        world = world.child(sheet);
    }

    let scroll_shared = view.map(|v| Arc::clone(&v.scroll));
    let scroll_layout = layout;
    let scroll_wake = waker_for(s);
    let canvas_bg = if t.dark { t.app_bg } else { t.sidebar_bg };
    let scroller = col()
        .key(scroll_key(doc_id))
        .w_full()
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .fill(canvas_bg)
        .focusable(true)
        .no_focus_ring()
        .scroll_xy()
        .on_layout_tx(move |s: &mut AppState, rect, tx| {
            let [w, h] = [rect[2], rect[3]];
            if w <= 1.0 || h <= 1.0 {
                tx.live_only();
                return;
            }
            let Some(preview) = find_pdf_by_id(s, doc_id) else {
                tx.live_only();
                return;
            };
            let dpr = tx.scale().clamp(0.5, 4.0);
            s.preview_ui.pdf.last_dpr = dpr;
            let (resized, first) = {
                let view = ensure_view_mut(s, &preview);
                let first = !view.initial_sync_done;
                let resized = (view.viewport[0] - w).abs() > 0.5
                    || (view.viewport[1] - h).abs() > 0.5
                    || (view.dpr - dpr).abs() > 0.001;
                if resized {
                    view.viewport = [w, h];
                    view.dpr = dpr;
                    view.relayout();
                }
                (resized, first)
            };
            if resized || first {
                let waker = waker_for(s);
                let synced = s.preview_ui.pdf.sync_doc(&preview, waker.as_ref(), tx);
                if !resized && !synced {
                    tx.live_only();
                }
            } else {
                tx.live_only();
            }
        })
        .on_scroll_offset(move |pos: ScrollPos| {
            let Some(shared) = scroll_shared.as_ref() else {
                return;
            };
            let x = pos.offset[0].max(0.0);
            let y = pos.offset[1].max(0.0);
            shared.set(x, y);
            let vh = if pos.viewport[1] > 1.0 {
                pos.viewport[1]
            } else {
                viewport[1]
            };
            let page = scroll_layout.page_at(y + vh * 0.4);
            let prev_page = shared.last_page.swap(page, Ordering::Relaxed);
            let prev_x = f32::from_bits(shared.last_sync_x_bits.load(Ordering::Relaxed));
            let prev_y = f32::from_bits(shared.last_sync_y_bits.load(Ordering::Relaxed));
            if (prev_page != page
                || (x - prev_x).abs() >= SCROLL_SYNC_STEP
                || (y - prev_y).abs() >= SCROLL_SYNC_STEP)
                && !shared.dirty.swap(true, Ordering::AcqRel)
                && let Some(wake) = scroll_wake.as_ref()
            {
                wake();
            }
        })
        .on_wheel(move |s: &mut AppState, e: WheelEvent, tx: &mut Tx| {
            let zoom_mod = if cfg!(target_os = "macos") {
                e.mods.cmd
            } else {
                e.mods.ctrl
            };
            if zoom_mod {
                return handle_magnify(s, doc_id, -e.dy / 200.0, tx);
            }
            false
        })
        .on_magnify(move |s: &mut AppState, e, tx| handle_magnify(s, doc_id, e.delta, tx))
        .child(world);

    let mut root = col()
        .key("pdf-preview")
        .w_full()
        .h_full()
        .min_h(0.0)
        .min_w(0.0)
        .on_key(move |s: &mut AppState, e, tx| {
            let both_cmd_ctrl = e.mods.cmd && e.mods.ctrl;
            if e.is_command('f') && !both_cmd_ctrl && !e.mods.alt && !e.mods.shift {
                open_find(s, doc_id);
                return true;
            }
            if e.is_command('g')
                && !both_cmd_ctrl
                && !e.mods.alt
                && s.preview_ui.pdf.find_open
                && !s.preview_ui.pdf.find_edit.text.trim().is_empty()
            {
                step_find(s, doc_id, !e.mods.shift, tx);
                return true;
            }
            if e.is_command('=') || e.is_command('+') {
                step_zoom(s, doc_id, 1, tx);
                return true;
            }
            if e.is_command('-') {
                step_zoom(s, doc_id, -1, tx);
                return true;
            }
            if e.is_command('0') {
                apply_zoom_change(s, doc_id, PdfZoomMode::FitWidth, 1.0, tx);
                return true;
            }
            if e.key == Key::Escape {
                if s.preview_ui.pdf.find_open {
                    s.preview_ui.pdf.close_find();
                    tx.focus(scroll_key(doc_id), false);
                    return true;
                }
                if let Some(view) = s.preview_ui.pdf.docs.get_mut(&doc_id)
                    && view.selection.take().is_some()
                {
                    return true;
                }
                return false;
            }
            if tx.text_focused() {
                return false;
            }
            if e.is_command('c') && !e.mods.shift && !e.mods.alt {
                if let Some(preview) = find_pdf_by_id(s, doc_id)
                    && let Some(sel) = s.preview_ui.pdf.docs.get(&doc_id).and_then(|v| v.selection)
                    && !sel.is_empty()
                {
                    if let Ok(copied) = preview.doc.selection_text(&sel) {
                        tx.copy(copied);
                    }
                    return true;
                }
                return false;
            }
            if e.is_command('a') && !e.mods.shift && !e.mods.alt {
                if let Some(preview) = find_pdf_by_id(s, doc_id)
                    && count > 0
                    && let Ok(last_tp) = preview.doc.text_page(count - 1)
                {
                    let end = TextPos::new(count - 1, last_tp.chars.len());
                    ensure_view_mut(s, &preview).selection = Some(Selection {
                        anchor_start: TextPos::new(0, 0),
                        anchor_end: TextPos::new(0, 0),
                        focus: end,
                        granularity: Granularity::Char,
                    });
                    return true;
                }
                return false;
            }
            match e.key {
                Key::Left | Key::PageUp => {
                    jump_to_page(s, doc_id, current.saturating_sub(1), None, tx);
                    true
                }
                Key::Right | Key::PageDown => {
                    jump_to_page(s, doc_id, current + 1, None, tx);
                    true
                }
                Key::Home => {
                    jump_to_page(s, doc_id, 0, None, tx);
                    true
                }
                Key::End => {
                    jump_to_page(s, doc_id, count.saturating_sub(1), None, tx);
                    true
                }
                _ => false,
            }
        })
        .child(toolbar)
        .child(hairline(t));

    if find_open {
        let mut find_input = TextInput::new(&s.preview_ui.pdf.find_edit)
            .label("Find in PDF")
            .placeholder("Find in document…")
            .leading_icon(&base_icons::SEARCH)
            .on_edit(|s: &mut AppState| &mut s.preview_ui.pdf.find_edit)
            .on_change(move |s: &mut AppState, _| update_find_query(s, doc_id))
            .on_key(move |s: &mut AppState, ev, tx| match ev.key {
                Key::Escape => {
                    s.preview_ui.pdf.close_find();
                    tx.focus(scroll_key(doc_id), false);
                    true
                }
                Key::Enter if ev.mods.shift => {
                    step_find(s, doc_id, false, tx);
                    true
                }
                _ => false,
            })
            .on_submit(move |s: &mut AppState, tx| step_find(s, doc_id, true, tx));
        if !s.preview_ui.pdf.find_edit.text.is_empty() {
            find_input = find_input
                .clear_button()
                .clear_button_label("Clear find")
                .on_action(move |s: &mut AppState, _| {
                    s.preview_ui.pdf.find_edit.text.clear();
                    s.preview_ui.pdf.find_edit.focused = true;
                    update_find_query(s, doc_id);
                });
        }
        let field = FilledInput::new(find_input, &s.preview_ui.pdf.find_edit)
            .build(k, t)
            .key(FIND_INPUT_KEY);
        let find_bar = row()
            .key("pdf-find-bar")
            .w_full()
            .px(8.0)
            .py(4.0)
            .gap(4.0)
            .center_y()
            .fill(t.panel_bg)
            .child(el().grow(1.0).min_w(0.0).child(field))
            .child(
                el().key("pdf-find-count")
                    .min_w(40.0)
                    .px(4.0)
                    .center()
                    .child(text(find_status).font(t.caption).color(t.text_muted)),
            )
            .child(
                ToolbarButton::new(&chat_icons::ARROW_UP, "Previous match")
                    .muted(true)
                    .disabled(!has_hits)
                    .on_click_tx(move |s, tx| step_find(s, doc_id, false, tx))
                    .build(k, t)
                    .key("pdf-find-prev"),
            )
            .child(
                ToolbarButton::new(&chat_icons::ARROW_DOWN, "Next match")
                    .muted(true)
                    .disabled(!has_hits)
                    .on_click_tx(move |s, tx| step_find(s, doc_id, true, tx))
                    .build(k, t)
                    .key("pdf-find-next"),
            )
            .child(
                ToolbarButton::new(&glyphs::CLOSE, "Close find bar")
                    .muted(true)
                    .on_click_tx(move |s, tx| {
                        s.preview_ui.pdf.close_find();
                        tx.focus(scroll_key(doc_id), false);
                    })
                    .build(k, t)
                    .key("pdf-find-close"),
            );
        root = root.child(find_bar).child(hairline(t));
    }

    root.child(k.scroll_bar(scroller).w_full().grow(1.0).min_h(0.0))
}

#[cfg(test)]
pub(super) mod tests {
    use std::fs;
    use std::time::{Duration, Instant};

    use rune::{Cx, Env, Runtime, Tx};

    use super::*;
    use crate::native::file_preview_read::{DEFAULT_PREVIEW_MAX_BYTES, load_file_preview_state};
    use crate::state::FilePreviewState;

    pub(in crate::views::preview) fn build_two_page_pdf() -> Vec<u8> {
        let mut data = String::from("%PDF-1.4\n");
        let mut offsets = Vec::new();
        let page = |content| {
            format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 80] /Resources << >> /Contents {content} 0 R >>"
            )
        };
        let fill = |color: &str| {
            let stream = format!("{color} rg 0 0 100 80 re f\n");
            format!("<< /Length {} >>\nstream\n{stream}endstream", stream.len())
        };
        for object in [
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
            "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>".to_string(),
            page(5),
            page(6),
            fill("1 0 0"),
            fill("0 1 0"),
        ] {
            offsets.push(data.len());
            data.push_str(&format!("{} 0 obj\n{object}\nendobj\n", offsets.len()));
        }
        let xref = data.len();
        data.push_str("xref\n0 7\n0000000000 65535 f \n");
        for offset in offsets {
            data.push_str(&format!("{offset:010} 00000 n \n"));
        }
        data.push_str(&format!(
            "trailer\n<< /Size 7 /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n"
        ));
        data.into_bytes()
    }

    fn build_text_and_link_pdf() -> Vec<u8> {
        let mut data = String::from("%PDF-1.4\n");
        let mut offsets = Vec::new();
        let stream = "BT /F1 12 Tf 10 50 Td (Hello Darkline) Tj ET\n";
        for object in [
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] /Resources << /Font << /F1 4 0 R >> >> /Contents 5 0 R /Annots [6 0 R] >>".to_string(),
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
            format!("<< /Length {} >>\nstream\n{stream}endstream", stream.len()),
            "<< /Type /Annot /Subtype /Link /Rect [10 40 120 70] /A << /S /URI /URI (https://example.org/docs) >> >>".to_string(),
        ] {
            offsets.push(data.len());
            data.push_str(&format!("{} 0 obj\n{object}\nendobj\n", offsets.len()));
        }
        let xref = data.len();
        data.push_str("xref\n0 7\n0000000000 65535 f \n");
        for offset in offsets {
            data.push_str(&format!("{offset:010} 00000 n \n"));
        }
        data.push_str(&format!(
            "trailer\n<< /Size 7 /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n"
        ));
        data.into_bytes()
    }

    fn read_pdf(bytes: &[u8]) -> FilePreviewState {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("report.pdf");
        fs::write(&path, bytes).unwrap();
        load_file_preview_state(
            &[dir.path().to_owned()],
            "ws",
            &path,
            DEFAULT_PREVIEW_MAX_BYTES,
        )
        .unwrap()
        // Tempdir drops here: Darkline must read exclusively from the authorized snapshot bytes.
    }

    fn render(s: &AppState, cx: &mut Cx<AppState>) -> El {
        let (k, t) = crate::theme::build_kit(cx.system_dark(), false, false);
        crate::views::shell::banners::build_inline_file_preview(
            s,
            s.active_file_preview.as_ref().unwrap(),
            &k,
            &t,
            true,
        )
    }

    fn runtime(preview: FilePreviewState) -> Runtime<AppState> {
        let mut state = AppState {
            scene_mode: true,
            active_file_preview: Some(preview),
            ..Default::default()
        };
        state.sync_preview_ui();
        let mut rt = Runtime::new(state, render, (620., 480.), Env::new(false, 1.));
        rt.frame(0.);
        rt.frame(0.05);
        rt
    }

    fn rect(rt: &Runtime<AppState>, key: &str) -> [f32; 4] {
        let r = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(key))
            .unwrap_or_else(|| panic!("missing {key}"))
            .rect;
        assert!(r[2] > 0. && r[3] > 0., "empty {key}: {r:?}");
        r
    }

    fn click(rt: &mut Runtime<AppState>, key: &str) {
        let [x, y, w, h] = rect(rt, key);
        rt.pointer_down(x + w * 0.5, y + h * 0.5);
        rt.pointer_up(x + w * 0.5, y + h * 0.5);
        rt.frame(1. / 60.);
    }

    fn pdf_handle(rt: &Runtime<AppState>) -> &PdfPreview {
        let Some(PreviewImage::Pdf(pdf)) = &rt.state.active_file_preview.as_ref().unwrap().image
        else {
            panic!("missing PDF preview");
        };
        pdf
    }

    fn doc_view(rt: &Runtime<AppState>) -> &PdfDocView {
        let id = pdf_handle(rt).doc_id();
        rt.state.preview_ui.pdf.docs.get(&id).unwrap()
    }

    #[test]
    fn pdf_navigation_uses_the_open_snapshot_and_zooms() {
        let bytes = build_two_page_pdf();
        let mut rt = runtime(read_pdf(&bytes));
        let fitted = rect(&rt, "pdf-page-0");
        assert_eq!(
            (doc_view(&rt).current_page, pdf_handle(&rt).page_count()),
            (0, 2)
        );
        assert_eq!(doc_view(&rt).zoom_mode, PdfZoomMode::FitWidth);
        assert_eq!(
            &pdf_handle(&rt).initial_preview.pixels.rgba()[..4],
            &[255, 0, 0, 255]
        );

        click(&mut rt, "pdf-zoom-in");
        assert_eq!(doc_view(&rt).zoom_mode, PdfZoomMode::Custom);
        assert!(doc_view(&rt).zoom > 1.0);
        let zoomed_w = rect(&rt, "pdf-page-0")[2];
        assert!(
            zoomed_w > fitted[2],
            "fitted={fitted:?} zoomed_w={zoomed_w}"
        );

        click(&mut rt, "pdf-zoom-out");
        let after_out = rect(&rt, "pdf-page-0")[2];
        assert!(
            after_out < zoomed_w,
            "zoomed_w={zoomed_w} after_out={after_out}"
        );

        click(&mut rt, "pdf-zoom");
        assert_eq!(doc_view(&rt).zoom_mode, PdfZoomMode::FitWidth);
        click(&mut rt, "pdf-zoom");
        assert_eq!(doc_view(&rt).zoom_mode, PdfZoomMode::FitPage);
        click(&mut rt, "pdf-zoom");
        assert_eq!(doc_view(&rt).zoom_mode, PdfZoomMode::FitWidth);

        click(&mut rt, "pdf-next");
        assert_eq!(doc_view(&rt).current_page, 1);

        let renderer = Arc::clone(rt.state.preview_ui.pdf.renderer.as_ref().unwrap());
        assert!(renderer.wait_idle(Duration::from_secs(5)));
        let mut tx = Tx::default();
        poll(&mut rt.state, &mut tx);
        let doc_id = pdf_handle(&rt).doc_id();
        let page1_has_green = rt.state.preview_ui.pdf.tiles.iter().any(|(k, sh)| {
            k.doc == doc_id
                && k.page == 1
                && sh.px.is_none()
                && sh.solid.g > 0.9
                && sh.solid.r < 0.1
        }) || rt.state.preview_ui.pdf.tiles.iter().any(|(k, sh)| {
            k.doc == doc_id
                && k.page == 1
                && sh
                    .px
                    .as_ref()
                    .is_some_and(|p| p.rgba().starts_with(&[0, 255, 0, 255]))
        });
        assert!(
            page1_has_green,
            "expected rendered green tile/preview for page 1"
        );
    }

    #[test]
    fn pdf_scales_inside_side_tab_on_open_resize_and_zoom() {
        let bytes = build_two_page_pdf();
        let preview = read_pdf(&bytes);
        let path = preview.path.clone();
        let title = preview.title.clone();
        let mut state = AppState {
            scene_mode: true,
            active_file_preview: Some(preview.clone()),
            ..Default::default()
        };
        state
            .shell_ui
            .open_file_previews
            .insert(path.clone(), preview);
        crate::views::shell::side_tabs::open_file_tab(&mut state, path, title);
        state.sync_preview_ui();

        fn render_tab(s: &AppState, cx: &mut Cx<AppState>) -> El {
            let (k, t) = crate::theme::build_kit(cx.system_dark(), false, false);
            let mut layer = Vec::new();
            let panel =
                crate::views::shell::side_tabs::build_side_tabs_panel(s, &k, &t, false, &mut layer);
            let pane_w = if s.shell_ui.preview_maximized {
                900.0
            } else {
                420.0
            };
            row()
                .w_full()
                .h_full()
                .child(col().w(pane_w).h(600.0).child(panel))
        }

        let mut rt = Runtime::new(state, render_tab, (1000., 700.), Env::new(false, 1.));
        rt.frame(0.);
        rt.frame(0.05);
        let narrow = rect(&rt, "pdf-page-0");
        let expected_narrow = 420.0 - PAGE_PADDING * 2.0 - 2.0;
        assert!(
            (narrow[2] - expected_narrow).abs() < 1.5,
            "narrow={narrow:?} expected={expected_narrow}"
        );
        assert!(
            (narrow[2] / narrow[3] - 1.25).abs() < 0.02,
            "aspect mismatch: {narrow:?}"
        );

        rt.update(|s, _| s.shell_ui.preview_maximized = true);
        rt.frame(0.);
        rt.frame(0.05);
        let wide = rect(&rt, "pdf-page-0");
        let expected_wide = 900.0 - PAGE_PADDING * 2.0 - 2.0;
        assert!(
            (wide[2] - expected_wide).abs() < 1.5,
            "wide={wide:?} expected={expected_wide}"
        );

        click(&mut rt, "pdf-zoom-in");
        let zoomed = rect(&rt, "pdf-page-0");
        assert!(
            zoomed[2] > wide[2] + 50.0,
            "wide={wide:?} zoomed={zoomed:?}"
        );
        assert_eq!(doc_view(&rt).zoom_mode, PdfZoomMode::Custom);
        assert!((doc_view(&rt).viewport[0] - 900.0).abs() < 1.5);
    }

    #[test]
    fn pdf_supports_find_links_and_idle_poll() {
        let mut rt = runtime(read_pdf(&build_text_and_link_pdf()));
        let doc_id = pdf_handle(&rt).doc_id();

        let renderer = Arc::clone(rt.state.preview_ui.pdf.renderer.as_ref().unwrap());
        assert!(renderer.wait_idle(Duration::from_secs(5)));
        let mut tx = Tx::default();
        poll(&mut rt.state, &mut tx);
        // Once settled, poll must return false so an idle window performs zero commits.
        assert!(!poll(&mut rt.state, &mut tx));

        // Open find bar and search for "darkline" (case-insensitive via reader-core's TextIndex).
        click(&mut rt, "pdf-find-toggle");
        assert!(rt.state.preview_ui.pdf.find_open);
        rt.update(|s, _| {
            s.preview_ui.pdf.find_edit.text = "darkline".into();
            update_find_query(s, doc_id);
        });
        let start = Instant::now();
        while doc_view(&rt).search.resolved_count() == 0 {
            assert!(start.elapsed() < Duration::from_secs(5), "search timed out");
            let mut tx = Tx::default();
            poll(&mut rt.state, &mut tx);
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(doc_view(&rt).search.current, Some((0, 0)));

        // Link hit-testing resolves the embedded HTTPS URI (in top-left y-down page space).
        let preview = find_pdf_by_id(&rt.state, doc_id).unwrap();
        let target = ensure_view_mut(&mut rt.state, &preview).link_at(
            &preview.doc,
            0,
            Point::new(30.0, 45.0),
        );
        assert_eq!(
            target,
            Some(LinkTarget::Uri("https://example.org/docs".into()))
        );

        // Text extraction and selection via reader-core match the rendered stream.
        let tp = preview.doc.text_page(0).unwrap();
        let sel = Selection::start(&tp, 0, Granularity::Line);
        assert_eq!(preview.doc.selection_text(&sel).unwrap(), "Hello Darkline");
        assert!(!tp.range_rects(0..tp.chars.len()).is_empty());
    }

    #[test]
    fn closing_pdf_prunes_viewer_state_and_does_not_spawn_renderer_when_unused() {
        let mut empty = AppState::default();
        let mut tx = Tx::default();
        assert!(!poll(&mut empty, &mut tx));
        assert!(empty.preview_ui.pdf.renderer.is_none());

        let mut rt = runtime(read_pdf(&build_two_page_pdf()));
        let doc_id = pdf_handle(&rt).doc_id();
        assert!(rt.state.preview_ui.pdf.docs.contains_key(&doc_id));
        rt.state.active_file_preview = None;
        poll(&mut rt.state, &mut tx);
        assert!(!rt.state.preview_ui.pdf.docs.contains_key(&doc_id));
        assert!(rt.state.preview_ui.pdf.tiles.is_empty());
    }
}
