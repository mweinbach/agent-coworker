//! Native PDF preview and editor powered by Darkline (`reader-core`, `reader-ops`,
//! `reader-render-gpu`, and `reader-ocr`).
//!
//! Only the native file reader opens the selected file; [`PdfPreview::with_version`] parses its
//! authorized, capped byte snapshot via [`Document::from_bytes`] so subsequent renders, text
//! extraction, OCR, edits, and searches never reopen the filesystem path. Pages render on
//! Darkline's background [`PageRenderer`] as low-resolution whole-page previews under sharp 512 px
//! tiles, and promote to GPU vector rendering via [`super::pdf_gpu::PdfCompositor`] once pipelines
//! and page display lists are ready (unless `READER_GPU=0`). Edits and annotations run on
//! [`EditDoc`] via in-memory overlays ([`Document::with_overlay`]) with undo/redo, and save
//! atomically through `NativeCommand::SavePdfPreview` using Darkline's durable temp-file writer.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::ops::Range;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::time::{Duration, Instant};

use cowork_protocol::file_change::FileChangeVersion;
use reader_core::{
    CancelToken, Document, ErrorKind, FindEvent, FindRequest, Granularity, LinkTarget, NamedAction,
    PageLink, PageMatches, PageRenderer, Point, Query, Rect, RenderRequest, SearchHit,
    SearchOptions, SearchOrder, Selection, Size, TILE, TextMatch, TextPos, Tile, TileJob, TileKey,
    TileKind,
};
use reader_ops::edit::{
    EditDoc, Op, Pick, SaveOptions,
    annots::{self, Markup, Shape},
};
use rune::{
    Color, Cursor, Drag, El, Icon, Key, Phase, Pixels, PointerEvent, ScrollPos, TextEdit, Tx,
    Waker, WheelEvent, col, el, icon, row, text,
};
use rune_kit::{ControlSize, Kit, TextInput, glyphs};

use super::pdf_gpu::{self, PdfGpuScenes};
use super::pdf_ocr::{OcrState, PdfOcr};
use crate::actions::{Action, NativeCommand, ShellAction};
use crate::state::{AppState, PreviewImage};
use crate::theme::{ThemeTokens, layout};
use crate::views::base::{
    FilledInput, ToolbarButton, composer_shadows, danger_button, ghost_button, hairline,
    icons as base_icons, primary_button, secondary_button,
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
const TOOLBAR_HEIGHT: f32 = 36.0;
const MOUNT_OVERSCAN: f32 = 240.0;
const RENDER_BUDGET: usize = 128 << 20;
const ZOOM_HOLD: Duration = Duration::from_millis(150);
const SCROLL_SYNC_STEP: f32 = 96.0;
const MAX_FIND_DRAIN_PER_POLL: usize = 64;
const SELECT_HIT_SLACK: f32 = 8.0;
const NOTE_MARKER_SIZE: f32 = 18.0;
const MIN_PAGE_PT: f32 = 1.0;
const MAX_PAGE_PT: f32 = 14_400.0;
const MAX_RENDER_SCALE: f32 = 64.0;
const MAX_LAYOUT_EXTENT: f32 = 1.0e9;

/// Linear 0..1 sRGB triples written into PDF annotations, matching `ThemeTokens::pdf_markup_colors`.
const MARKUP_RGB: [[f64; 3]; 4] = [
    [1.0, 0.85, 0.2],   // yellow
    [0.30, 0.79, 0.39], // green
    [0.30, 0.64, 1.0],  // blue
    [1.0, 0.42, 0.51],  // rose
];
const MARKUP_NAMES: [&str; 4] = ["Yellow", "Green", "Blue", "Rose"];

static ICON_HIGHLIGHT: Icon = Icon {
    name: "pdf-highlight",
    view: 24.0,
    body: r#"<path d="m9 11-6 6v3h9l3-3m-6-6 9-9 4 4-9 9m-4-4 4 4" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/>"#,
};
static ICON_UNDERLINE: Icon = Icon {
    name: "pdf-underline",
    view: 24.0,
    body: r#"<g fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"><path d="M6 3v7a6 6 0 0 0 12 0V3M4 21h16"/></g>"#,
};
static ICON_STRIKE: Icon = Icon {
    name: "pdf-strike",
    view: 24.0,
    body: r#"<path d="M16 4H9a3 3 0 0 0-2.83 4M14 12a4 4 0 0 1 0 8H6M4 12h16" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/>"#,
};
static ICON_ROTATE_CW: Icon = Icon {
    name: "pdf-rotate-cw",
    view: 24.0,
    body: r#"<path d="M21 12a9 9 0 1 1-9-9c2.52 0 4.93 1 6.74 2.74L21 8M21 3v5h-5" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/>"#,
};
static ICON_UNDO: Icon = Icon {
    name: "pdf-undo",
    view: 24.0,
    body: r#"<path d="m9 5-5 5 5 5M4 10h10a6 6 0 0 1 6 6v2" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/>"#,
};
static ICON_REDO: Icon = Icon {
    name: "pdf-redo",
    view: 24.0,
    body: r#"<path d="m15 5 5 5-5 5m5-5H10a6 6 0 0 0-6 6v2" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

fn scroll_key(doc_id: u64) -> String {
    format!("pdf-scroll-{doc_id}")
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum PdfZoomMode {
    #[default]
    FitWidth,
    FitPage,
    Custom,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum PdfTool {
    #[default]
    Select,
    Note,
}

#[derive(Clone, Copy)]
enum TextMarkKind {
    Highlight,
    Underline,
    StrikeOut,
}

#[derive(Clone, Debug)]
struct SelectedAnnot {
    page: usize,
    annot_index: usize,
    subtype: String,
    author: Option<String>,
}

#[derive(Clone)]
struct SavedPose {
    current_page: usize,
    zoom_mode: PdfZoomMode,
    zoom: f32,
    scroll: [f32; 2],
    editing: bool,
}

struct InitialPreview {
    key: TileKey,
    pixels: Pixels,
    solid: Option<Color>,
}

/// Immutable handle to an opened PDF snapshot stored inside [`PreviewImage::Pdf`].
///
/// Cheap to clone across `active_file_preview` and `open_file_previews`. Per-document viewport,
/// zoom, scroll, selection, search, GPU, OCR, and edit state live in [`PdfViewerState`], keyed by
/// [`Document::id`].
#[derive(Clone)]
pub struct PdfPreview {
    doc: Document,
    sizes: Arc<Vec<Size>>,
    sizes_exact: bool,
    version: Option<FileChangeVersion>,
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

/// Cheaply cloned [`EditDoc`] snapshot sent to the background worker so PDF encoding never blocks
/// the UI thread.
#[derive(Clone)]
pub struct PdfSaveDoc(Arc<EditDoc>);

impl PdfSaveDoc {
    fn new(doc: EditDoc) -> Self {
        Self(Arc::new(doc))
    }

    pub(crate) fn encode(&self) -> Result<Vec<u8>, String> {
        let mut buf = Vec::new();
        self.0
            .save_to(&mut buf, &SaveOptions::default())
            .map_err(|err| format!("Could not encode PDF: {err}"))?;
        Ok(buf)
    }
}

impl std::fmt::Debug for PdfSaveDoc {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PdfSaveDoc")
            .field("state_mark", &self.0.state_mark())
            .finish_non_exhaustive()
    }
}

impl PartialEq for PdfSaveDoc {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

fn sanitize_size(size: Size) -> Size {
    if size.w.is_finite() && size.h.is_finite() && size.w > 0.0 && size.h > 0.0 {
        Size::new(
            size.w.clamp(MIN_PAGE_PT, MAX_PAGE_PT),
            size.h.clamp(MIN_PAGE_PT, MAX_PAGE_PT),
        )
    } else {
        Size::new(612.0, 792.0)
    }
}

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

fn annot_marker_color(rgb: Option<[f32; 3]>, fallback: Color) -> Color {
    rgb.map_or(fallback, |[r, g, b]| Color {
        r: rune::color::srgb_decode(r.clamp(0.0, 1.0)),
        g: rune::color::srgb_decode(g.clamp(0.0, 1.0)),
        b: rune::color::srgb_decode(b.clamp(0.0, 1.0)),
        a: 0.95,
    })
}

impl PdfPreview {
    #[allow(dead_code)]
    pub(crate) fn new(bytes: Vec<u8>) -> Result<Self, String> {
        Self::open_bytes(bytes, None)
    }

    /// Opens a PDF from an authorized, complete byte snapshot and renders page 0's preview so the
    /// first frame displays immediately without blocking the UI thread.
    pub(crate) fn with_version(bytes: Vec<u8>, version: FileChangeVersion) -> Result<Self, String> {
        Self::open_bytes(bytes, Some(version))
    }

    fn open_bytes(bytes: Vec<u8>, version: Option<FileChangeVersion>) -> Result<Self, String> {
        let doc = Document::from_bytes(bytes, None).map_err(|err| match err.kind {
            ErrorKind::Encrypted => "The file is password protected.".to_string(),
            ErrorKind::Truncated => "The file is incomplete or truncated.".to_string(),
            _ => "The file is invalid or unreadable.".to_string(),
        })?;
        if doc.page_count() == 0 {
            return Err("The document has no pages.".into());
        }
        let (raw_sizes, sizes_exact) = doc.page_sizes_quick(&[0]);
        let sizes: Vec<Size> = raw_sizes.into_iter().map(sanitize_size).collect();
        let first_size = sizes[0];
        let key = preview_key(doc.id(), 0, first_size, doc.layer_generation());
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
            version,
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
        let dpr = if dpr.is_finite() {
            dpr.clamp(0.5, 4.0)
        } else {
            1.0
        };
        let vw = if viewport[0].is_finite() {
            viewport[0].clamp(1.0, MAX_LAYOUT_EXTENT)
        } else {
            DEFAULT_VIEWPORT[0]
        };
        let vh = if viewport[1].is_finite() {
            viewport[1].clamp(1.0, MAX_LAYOUT_EXTENT)
        } else {
            DEFAULT_VIEWPORT[1]
        };
        // Reserve 2 pt for the sheet's left/right outline so Fit Width never overflows.
        let avail_w = (vw - PAGE_PADDING * 2.0 - 2.0).max(160.0);
        let avail_h = (vh - PAGE_PADDING * 2.0 - 2.0).max(160.0);
        let ref_size = sanitize_size(
            sizes
                .get(ref_page.min(sizes.len().saturating_sub(1)))
                .copied()
                .unwrap_or_else(|| Size::new(612.0, 792.0)),
        );
        let fit_w = avail_w / ref_size.w;
        let raw_zoom = match zoom_mode {
            PdfZoomMode::FitWidth => fit_w,
            PdfZoomMode::FitPage => fit_w.min(avail_h / ref_size.h),
            PdfZoomMode::Custom => {
                let z = if custom_zoom.is_finite() {
                    custom_zoom.clamp(MIN_ZOOM, MAX_ZOOM)
                } else {
                    1.0
                };
                fit_w * z
            }
        };
        let render_scale = if raw_zoom.is_nan() {
            dpr
        } else {
            (raw_zoom * dpr).clamp(0.0, MAX_RENDER_SCALE)
        };
        let zoom = (TileKey::quantize(render_scale) as f32 / 256.0 / dpr).max(0.05);
        let snap = |v: f32| {
            let snapped = (v * dpr).round() / dpr;
            if snapped.is_finite() { snapped } else { v }
        };

        let max_page_w = sizes
            .iter()
            .map(|s| sanitize_size(*s).w * zoom)
            .fold(0.0_f32, f32::max);
        let raw_width = vw.max(max_page_w + PAGE_PADDING * 2.0);
        let width = if raw_width.is_finite() {
            raw_width.min(MAX_LAYOUT_EXTENT)
        } else {
            MAX_LAYOUT_EXTENT
        };
        let len = sizes.len();
        let mut tops = Vec::with_capacity(len);
        let mut bottoms = Vec::with_capacity(len);
        let mut lefts = Vec::with_capacity(len);
        let mut y = PAGE_PADDING;
        for (idx, s) in sizes.iter().enumerate() {
            let s = sanitize_size(*s);
            if idx > 0 {
                y = (y + PAGE_GAP).min(MAX_LAYOUT_EXTENT);
            }
            let top = snap(y).min(MAX_LAYOUT_EXTENT);
            let ph = (s.h * zoom).clamp(1.0, MAX_LAYOUT_EXTENT);
            let pw = (s.w * zoom).clamp(1.0, MAX_LAYOUT_EXTENT);
            let bottom = (top + ph).min(MAX_LAYOUT_EXTENT);
            tops.push(top);
            bottoms.push(bottom);
            lefts.push(snap(((width - pw) * 0.5).max(PAGE_PADDING)));
            y = bottom;
        }
        let raw_height = vh.max(y + PAGE_PADDING);
        let height = if raw_height.is_finite() {
            raw_height.min(MAX_LAYOUT_EXTENT)
        } else {
            MAX_LAYOUT_EXTENT
        };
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

struct LatestSlot<J> {
    pending: Option<J>,
    shutdown: bool,
}

/// Lazily-started single-thread worker whose pending slot keeps only the newest job.
struct LatestWorker<J: Send + 'static> {
    name: &'static str,
    shared: Arc<(Mutex<LatestSlot<J>>, Condvar)>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl<J: Send + 'static> LatestWorker<J> {
    fn new(name: &'static str) -> Self {
        Self {
            name,
            shared: Arc::new((
                Mutex::new(LatestSlot {
                    pending: None,
                    shutdown: false,
                }),
                Condvar::new(),
            )),
            handle: None,
        }
    }

    fn clear_pending(&self) {
        self.shared
            .0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .pending = None;
    }

    fn submit(&mut self, job: J, run: fn(J)) {
        if self
            .handle
            .as_ref()
            .is_some_and(std::thread::JoinHandle::is_finished)
            && let Some(dead) = self.handle.take()
        {
            let _ = dead.join();
        }
        {
            let mut slot = self.shared.0.lock().unwrap_or_else(|e| e.into_inner());
            slot.pending = Some(job);
        }
        if self.handle.is_none() {
            let shared = Arc::clone(&self.shared);
            self.handle = std::thread::Builder::new()
                .name(self.name.into())
                .spawn(move || {
                    let (lock, cv) = &*shared;
                    loop {
                        let next = {
                            let mut slot = lock.lock().unwrap_or_else(|e| e.into_inner());
                            loop {
                                if slot.shutdown {
                                    return;
                                }
                                if let Some(job) = slot.pending.take() {
                                    break job;
                                }
                                slot = cv.wait(slot).unwrap_or_else(|e| e.into_inner());
                            }
                        };
                        run(next);
                    }
                })
                .ok();
            if self.handle.is_none() {
                self.clear_pending();
            }
        } else {
            self.shared.1.notify_one();
        }
    }
}

impl<J: Send + 'static> Drop for LatestWorker<J> {
    fn drop(&mut self) {
        {
            let mut slot = self.shared.0.lock().unwrap_or_else(|e| e.into_inner());
            slot.shutdown = true;
            slot.pending = None;
        }
        self.shared.1.notify_one();
        // Detach rather than joining so closing a PDF while a background job is running never
        // blocks the UI thread.
        drop(self.handle.take());
    }
}

enum FindMsg {
    Page(u64, PageMatches),
    Done(u64, usize),
}

struct FindJob {
    doc: Document,
    req: FindRequest,
    cancel: CancelToken,
    generation: u64,
    tx: mpsc::Sender<FindMsg>,
    waker: Option<Waker>,
}

fn run_find_job(job: FindJob) {
    if job.cancel.is_cancelled() {
        return;
    }
    let res = job.doc.find(&job.req, &job.cancel, |event| {
        if let FindEvent::Page(pm) = event
            && !pm.matches.is_empty()
        {
            if job.tx.send(FindMsg::Page(job.generation, pm)).is_err() {
                return false;
            }
            if let Some(w) = job.waker.as_ref() {
                w();
            }
        }
        true
    });
    let total = res.map_or(0, |s| s.progress.hits);
    let _ = job.tx.send(FindMsg::Done(job.generation, total));
    if let Some(w) = job.waker.as_ref() {
        w();
    }
}

struct SizesJob {
    doc: Document,
    tx: mpsc::Sender<Vec<Size>>,
    waker: Option<Waker>,
}

fn run_sizes_job(job: SizesJob) {
    let exact: Vec<Size> = job
        .doc
        .page_sizes()
        .into_iter()
        .map(sanitize_size)
        .collect();
    if job.tx.send(exact).is_ok()
        && let Some(w) = job.waker.as_ref()
    {
        w();
    }
}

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
    worker: LatestWorker<FindJob>,
}

impl Default for PdfSearch {
    fn default() -> Self {
        Self {
            generation: 0,
            query: String::new(),
            cancel: CancelToken::new(),
            rx: None,
            done: false,
            start_page: 0,
            pages: BTreeMap::new(),
            resolved: HashMap::new(),
            total_hits: 0,
            current: None,
            worker: LatestWorker::new("cowork-pdf-find"),
        }
    }
}

impl Drop for PdfSearch {
    fn drop(&mut self) {
        self.cancel.cancel();
        self.rx = None;
        self.worker.clear_pending();
    }
}

impl PdfSearch {
    fn clear(&mut self) {
        self.cancel.cancel();
        self.worker.clear_pending();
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
        self.worker.submit(
            FindJob {
                doc,
                req,
                cancel,
                generation,
                tx,
                waker,
            },
            run_find_job,
        );
    }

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

pub(crate) struct PdfDocView {
    base_doc: Document,
    display_doc: Document,
    edit: Option<EditDoc>,
    saved_mark: u64,
    file_version: Option<FileChangeVersion>,
    sizes: Arc<Vec<Size>>,
    sizes_rx: Option<mpsc::Receiver<Vec<Size>>>,
    sizes_worker: LatestWorker<SizesJob>,
    current_page: usize,
    ref_page: usize,
    zoom_mode: PdfZoomMode,
    /// Relative to fit-width when `zoom_mode == PdfZoomMode::Custom`.
    zoom: f32,
    viewport: [f32; 2],
    dpr: f32,
    layout: PdfLayout,
    scroll: Arc<ScrollShared>,
    pending_scroll: Option<[f32; 2]>,
    selection: Option<Selection>,
    selecting: bool,
    links_cache: HashMap<usize, Vec<PageLink>>,
    hover_link: Option<bool>,
    search: PdfSearch,
    initial_sync_done: bool,
    zoom_since: Option<(u32, Instant)>,
    zoom_hold_active: bool,
    sharp_scale: Option<u32>,
    editing: bool,
    tool: PdfTool,
    color_idx: usize,
    selected_annot: Option<SelectedAnnot>,
    pub(crate) saving: bool,
    pending_save_req: Option<String>,
    pending_save_mark: Option<u64>,
    stale: bool,
    pending_external_version: Option<Option<FileChangeVersion>>,
    save_error: Option<String>,
    save_conflict: bool,
    pending_leave: Option<Action>,
}

impl PdfDocView {
    fn new(preview: &PdfPreview, waker: Option<Waker>) -> Self {
        let sizes = Arc::clone(&preview.sizes);
        let mut sizes_worker = LatestWorker::new("cowork-pdf-sizes");
        let sizes_rx = if preview.sizes_exact {
            None
        } else {
            let (tx, rx) = mpsc::channel();
            sizes_worker.submit(
                SizesJob {
                    doc: preview.doc.clone(),
                    tx,
                    waker,
                },
                run_sizes_job,
            );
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
            base_doc: preview.doc.clone(),
            display_doc: preview.doc.clone(),
            edit: None,
            saved_mark: 0,
            file_version: preview.version.clone(),
            sizes,
            sizes_rx,
            sizes_worker,
            current_page: 0,
            ref_page: 0,
            zoom_mode: PdfZoomMode::FitWidth,
            zoom: 1.0,
            viewport: DEFAULT_VIEWPORT,
            dpr: 1.0,
            layout,
            scroll: Arc::new(ScrollShared::default()),
            pending_scroll: None,
            selection: None,
            selecting: false,
            links_cache: HashMap::new(),
            hover_link: None,
            search: PdfSearch::default(),
            initial_sync_done: false,
            zoom_since: None,
            zoom_hold_active: false,
            sharp_scale: None,
            editing: false,
            tool: PdfTool::Select,
            color_idx: 0,
            selected_annot: None,
            saving: false,
            pending_save_req: None,
            pending_save_mark: None,
            stale: false,
            pending_external_version: None,
            save_error: None,
            save_conflict: false,
            pending_leave: None,
        }
    }

    fn request_sizes(&mut self, waker: Option<Waker>) {
        let (tx, rx) = mpsc::channel();
        self.sizes_rx = Some(rx);
        self.sizes_worker.submit(
            SizesJob {
                doc: self.display_doc.clone(),
                tx,
                waker,
            },
            run_sizes_job,
        );
    }

    fn render_id(&self) -> u64 {
        self.display_doc.id()
    }

    pub(crate) fn dirty(&self) -> bool {
        self.edit
            .as_ref()
            .is_some_and(|e| e.state_mark() != self.saved_mark)
    }

    fn can_undo(&self) -> bool {
        self.edit.as_ref().is_some_and(EditDoc::can_undo)
    }

    fn can_redo(&self) -> bool {
        self.edit.as_ref().is_some_and(EditDoc::can_redo)
    }

    fn ensure_edit(&mut self, path: Option<&std::path::Path>) -> Result<&mut EditDoc, String> {
        if self.edit.is_none() {
            let pdf = self
                .base_doc
                .engine_file()
                .ok_or_else(|| "This PDF cannot be edited in place.".to_string())?;
            let ed = reader_ops::edit::open_engine(pdf, None, path)
                .map_err(|e| format!("Could not open PDF for editing: {e}"))?;
            self.saved_mark = ed.state_mark();
            self.edit = Some(ed);
        }
        Ok(self.edit.as_mut().expect("edit initialized"))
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

    fn link_at(&mut self, page: usize, pt: Point) -> Option<LinkTarget> {
        let doc = &self.display_doc;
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

    fn apply_pose(&mut self, pose: SavedPose) {
        self.current_page = pose.current_page.min(self.sizes.len().saturating_sub(1));
        self.ref_page = self.current_page;
        self.zoom_mode = pose.zoom_mode;
        self.zoom = pose.zoom.clamp(MIN_ZOOM, MAX_ZOOM);
        self.editing = pose.editing;
        self.scroll.set(pose.scroll[0], pose.scroll[1]);
        self.scroll
            .last_page
            .store(self.current_page, Ordering::Relaxed);
        self.pending_scroll = Some(pose.scroll);
        self.relayout();
    }
}

/// Ephemeral PDF viewer host stored once on `PreviewUiState`.
///
/// The background [`PageRenderer`], [`PdfGpuScenes`], and [`PdfOcr`] workers are all constructed
/// lazily on first PDF use, so windows that never open a PDF allocate zero worker threads.
pub(crate) struct PdfViewerState {
    renderer: Option<Arc<PageRenderer>>,
    pub(crate) gpu: Option<PdfGpuScenes>,
    ocr: Option<PdfOcr>,
    notify_has_waker: bool,
    landed: Arc<AtomicBool>,
    pub(crate) docs: HashMap<u64, PdfDocView>,
    tiles: HashMap<TileKey, ShownTile>,
    active_doc: Option<u64>,
    pub(crate) find_open: bool,
    pub(crate) find_edit: TextEdit,
    annot_edit: TextEdit,
    last_dpr: f32,
    last_saved_version: Option<(String, FileChangeVersion)>,
    saved_poses: HashMap<String, SavedPose>,
}

impl Default for PdfViewerState {
    fn default() -> Self {
        Self {
            renderer: None,
            gpu: None,
            ocr: None,
            notify_has_waker: false,
            landed: Arc::new(AtomicBool::new(false)),
            docs: HashMap::new(),
            tiles: HashMap::new(),
            active_doc: None,
            find_open: false,
            find_edit: TextEdit::default(),
            annot_edit: TextEdit::default(),
            last_dpr: 1.0,
            last_saved_version: None,
            saved_poses: HashMap::new(),
        }
    }
}

impl Drop for PdfViewerState {
    fn drop(&mut self) {
        for view in self.docs.values_mut() {
            view.search.cancel.cancel();
        }
        if let Some(r) = self.renderer.as_ref() {
            r.want(Vec::new());
        }
    }
}

impl PdfViewerState {
    pub(crate) fn has_open_docs(&self) -> bool {
        !self.docs.is_empty()
    }

    pub(crate) fn active_visible_pages(&self) -> Option<(u64, Range<usize>)> {
        let base_id = self.active_doc?;
        let view = self.docs.get(&base_id)?;
        let y = view.scroll.pos()[1];
        Some((view.render_id(), view.layout.range(y, y + view.viewport[1])))
    }

    pub(crate) fn forget_cpu_tiles_for_gpu(&mut self, display_id: u64, pages: Range<usize>) {
        if let Some(r) = self.renderer.as_ref() {
            r.forget_tiles(display_id, pages.clone());
        }
        if let Some(base_id) = self.active_doc
            && let Some(view) = self.docs.get(&base_id)
            && view.render_id() == display_id
        {
            view.display_doc.forget_lists(pages, false);
        }
    }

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
            if let Some(g) = self.gpu.as_ref()
                && let Some(w) = waker.cloned()
            {
                g.set_waker(w);
            }
            if let Some(o) = self.ocr.as_ref()
                && let Some(w) = waker.cloned()
            {
                o.set_waker(w);
            }
            self.notify_has_waker = true;
        } else if waker.is_none() && !self.notify_has_waker {
            let landed = Arc::clone(&self.landed);
            renderer.set_notify(move || {
                landed.store(true, Ordering::Release);
            });
        }
        Arc::clone(renderer)
    }

    fn ensure_gpu(&mut self, waker: Option<&Waker>) {
        if self.gpu.is_none()
            && let Some(scenes) = PdfGpuScenes::new()
        {
            if let Some(w) = waker.cloned() {
                scenes.set_waker(w);
            }
            self.gpu = Some(scenes);
        } else if let Some(g) = self.gpu.as_ref()
            && let Some(w) = waker.cloned()
        {
            g.set_waker(w);
        }
    }

    fn ensure_ocr(&mut self, waker: Option<&Waker>) -> &mut PdfOcr {
        let ocr = self.ocr.get_or_insert_with(PdfOcr::default);
        if let Some(w) = waker.cloned() {
            ocr.set_waker(w);
        }
        ocr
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
        self.annot_edit.focused = false;
    }

    fn give_back_tile(&self, renderer: &PageRenderer, key: TileKey, shown: ShownTile) {
        let Some(lent) = shown.lent.filter(|_| !shown.provisional) else {
            return;
        };
        let Some(view) = self.docs.values().find(|v| v.render_id() == key.doc) else {
            return;
        };
        if matches!(key.kind, TileKind::Tile { .. })
            && (TileKey::quantize(view.layout.zoom * view.dpr) != key.scale_q
                || self
                    .gpu
                    .as_ref()
                    .is_some_and(|g| g.draws(key.doc, key.page as usize)))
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
                let rid = view.render_id();
                self.tiles.retain(|k, _| k.doc != *id && k.doc != rid);
                if let Some(r) = self.renderer.as_ref() {
                    r.forget(*id);
                    if rid != *id {
                        r.forget(rid);
                    }
                }
                if let Some(g) = self.gpu.as_ref() {
                    g.forget(*id);
                    if rid != *id {
                        g.forget(rid);
                    }
                }
                if let Some(o) = self.ocr.as_mut() {
                    o.forget(*id);
                    if rid != *id {
                        o.forget(rid);
                    }
                }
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

    fn sync_doc(
        &mut self,
        preview: &PdfPreview,
        waker: Option<&Waker>,
        scene_mode: bool,
        tx: &mut Tx,
    ) -> bool {
        let base_id = preview.doc.id();
        self.active_doc = Some(base_id);
        let renderer = self.ensure_renderer(waker);
        if !scene_mode {
            self.ensure_gpu(waker);
        }

        let (
            doc,
            render_id,
            scroll,
            viewport,
            dpr,
            zoom,
            current_q,
            layers,
            vis,
            near,
            view_rect,
            shown_rect,
            layout_snapshot,
            sizes_snapshot,
            sharp_scale,
            mut zoom_since,
            mut changed,
        ) = {
            let view = self
                .docs
                .entry(base_id)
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
            let layers = view.display_doc.layer_generation();
            let half_tile = TILE as f32 / dpr * 0.5;
            let view_rect = Rect::from_xywh(scroll[0], scroll[1], vw, vh);
            let shown_rect = view_rect.inflate(half_tile, half_tile);
            let vis = view.layout.range(view_rect.y0, view_rect.y1);
            let near = view.layout.range(view_rect.y0 - vh, view_rect.y1 + vh);
            for page in vis.clone() {
                if view.search.pages.contains_key(&page)
                    && !view.search.resolved.contains_key(&page)
                {
                    view.search.ensure_resolved(&view.display_doc, page);
                    changed = true;
                }
            }
            (
                view.display_doc.clone(),
                view.render_id(),
                scroll,
                [vw, vh],
                dpr,
                zoom,
                current_q,
                layers,
                vis,
                near,
                view_rect,
                shown_rect,
                view.layout.clone(),
                Arc::clone(&view.sizes),
                view.sharp_scale,
                view.zoom_since,
                changed,
            )
        };
        let _ = scroll;
        let rs = zoom * dpr;

        // Feed GPU scene builders once GPU pipelines are ready/racing or initial CPU tiles settled.
        if let Some(g) = self.gpu.as_ref()
            && !scene_mode
            && (g.on_gpu() || g.is_racing() || sharp_scale.is_some())
        {
            g.want(
                &doc,
                vis.clone().chain(near.clone().filter(|p| !vis.contains(p))),
                rs,
            );
        }

        // Feed background OCR for visible pages and one page ahead/behind in live windows.
        if !scene_mode {
            let ocr_pages: Vec<usize> = vis
                .clone()
                .chain(
                    [
                        vis.start.saturating_sub(1),
                        vis.end.min(sizes_snapshot.len().saturating_sub(1)),
                    ]
                    .into_iter()
                    .filter(|p| !vis.contains(p)),
                )
                .collect();
            self.ensure_ocr(waker).want(&doc, ocr_pages);
        }

        let gpu_draws = |page: usize| {
            !scene_mode && self.gpu.as_ref().is_some_and(|g| g.draws(render_id, page))
        };
        let mut jobs: Vec<TileJob> = Vec::new();
        let mut show: HashSet<TileKey> = HashSet::new();
        let make_job = |key: TileKey| TileJob {
            doc: doc.clone(),
            key,
        };
        let has_initial_preview =
            |k: &TileKey| render_id == base_id && *k == preview.initial_preview.key;

        for page in vis.clone() {
            let k = preview_key(render_id, page, sizes_snapshot[page], layers);
            if !has_initial_preview(&k) {
                jobs.push(make_job(k));
            }
            show.insert(k);
        }

        let mut tiles = Vec::new();
        for page in vis.clone().filter(|p| !gpu_draws(*p)) {
            tiles_in(
                (render_id, layers),
                page,
                layout_snapshot.page_rect(page),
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
            let r = layout_snapshot.page_rect(k.page as usize);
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

        for page in near.clone() {
            if !vis.contains(&page) {
                let k = preview_key(render_id, page, sizes_snapshot[page], layers);
                if !has_initial_preview(&k) {
                    jobs.push(make_job(k));
                }
                show.insert(k);
            }
        }
        let ahead_rect = Rect::new(
            view_rect.x0,
            view_rect.y0 - viewport[1] * 0.5,
            view_rect.x1,
            view_rect.y1 + viewport[1] * 0.5,
        );
        let mut ahead = Vec::new();
        for page in layout_snapshot
            .range(ahead_rect.y0, ahead_rect.y1)
            .filter(|p| !gpu_draws(*p))
        {
            tiles_in(
                (render_id, layers),
                page,
                layout_snapshot.page_rect(page),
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

        jobs.retain(|j| !self.tiles.get(&j.key).is_some_and(|sh| sh.lent.is_some()));
        renderer.want(jobs);

        let now = Instant::now();
        let since = match zoom_since {
            Some((q, at)) if q == current_q => at,
            _ => {
                zoom_since = Some((current_q, now));
                now
            }
        };
        let on_screen = |k: &TileKey| -> bool {
            let r = layout_snapshot.page_rect(k.page as usize);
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
        let mut missing_tiles: HashSet<u32> = tiles
            .iter()
            .filter(|k| on_screen(k) && !self.tiles.contains_key(k) && !renderer.has(k))
            .map(|k| k.page)
            .collect();
        if let Some(g) = self.gpu.as_ref()
            && !scene_mode
        {
            missing_tiles.extend(
                vis.clone()
                    .filter(|&p| g.draws(render_id, p) && !g.has(render_id, p))
                    .map(|p| p as u32),
            );
        }
        let held: HashSet<u32> = if since.elapsed() >= ZOOM_HOLD {
            HashSet::new()
        } else {
            let mut h = HashSet::new();
            for page in vis.clone() {
                let p = page as u32;
                let has_old = self.tiles.keys().any(|k| {
                    k.doc == render_id
                        && k.page == p
                        && matches!(k.kind, TileKind::Tile { .. })
                        && k.scale_q != current_q
                });
                let all_new_ready = tiles
                    .iter()
                    .filter(|k| k.page == p && on_screen(k))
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

        for &k in &show {
            let stale = self.tiles.get(&k).is_some_and(|sh| sh.provisional);
            if !(stale || !self.tiles.contains_key(&k)) || !on_screen(&k) {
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

        let sharp_now = tiles.iter().any(&on_screen)
            && tiles
                .iter()
                .filter(|k| on_screen(k))
                .all(|k| self.tiles.get(k).is_some_and(|sh| !sh.provisional));
        let mut next_sharp = sharp_scale;
        if sharp_now && next_sharp != Some(current_q) {
            next_sharp = Some(current_q);
            renderer.forget_other_scales(render_id, &[current_q]);
        }

        if let Some(view) = self.docs.get_mut(&base_id) {
            view.zoom_since = zoom_since;
            view.zoom_hold_active = !held.is_empty();
            view.sharp_scale = next_sharp;
        }

        let incomplete: HashSet<u32> = tiles
            .iter()
            .filter(|k| !self.tiles.contains_key(k))
            .map(|k| k.page)
            .collect();
        let gone: Vec<(TileKey, ShownTile)> = self
            .tiles
            .extract_if(|k, _| {
                if k.doc != render_id {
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
    if r.is_empty() || !zoom.is_finite() || zoom <= 0.0 || !rs.is_finite() || rs <= 0.0 {
        return;
    }
    let k = rs / zoom;
    if !k.is_finite() || k <= 0.0 {
        return;
    }
    let fw = (page_rect.width() * k).ceil();
    let fh = (page_rect.height() * k).ceil();
    let t = TILE as f32;
    let max_end = usize::from(u16::MAX) + 1;
    let c0 = ((((r.x0 - page_rect.x0) * k) / t).floor().max(0.0) as usize).min(max_end);
    let c1 = ((((r.x1 - page_rect.x0) * k).min(fw) / t).ceil().max(0.0) as usize).min(max_end);
    let r0 = ((((r.y0 - page_rect.y0) * k) / t).floor().max(0.0) as usize).min(max_end);
    let r1 = ((((r.y1 - page_rect.y0) * k).min(fh) / t).ceil().max(0.0) as usize).min(max_end);
    for row in r0..r1 {
        for col in c0..c1 {
            out.push(TileKey::tile(doc, page, rs, col as u32, row as u32).with_layers(layers));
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

fn active_pdf_with_path(s: &AppState) -> Option<(String, PdfPreview)> {
    if let Some(preview) = s.active_file_preview.as_ref()
        && let Some(PreviewImage::Pdf(pdf)) = preview.image.as_ref()
    {
        return Some((preview.path.clone(), pdf.clone()));
    }
    if let Some(crate::views::shell::side_tabs::SideTab::File { path, .. }) =
        &s.shell_ui.active_side_tab
        && let Some(preview) = crate::views::shell::side_tabs::open_file_preview(s, path)
        && let Some(PreviewImage::Pdf(pdf)) = preview.image.as_ref()
    {
        return Some((preview.path.clone(), pdf.clone()));
    }
    None
}

fn active_pdf_preview(s: &AppState) -> Option<PdfPreview> {
    active_pdf_with_path(s).map(|(_, p)| p)
}

fn find_pdf_meta_by_id(s: &AppState, doc_id: u64) -> Option<(String, String, PdfPreview)> {
    if let Some(p) = s.active_file_preview.as_ref()
        && let Some(PreviewImage::Pdf(pdf)) = p.image.as_ref()
        && pdf.doc_id() == doc_id
    {
        return Some((p.workspace_id.clone(), p.path.clone(), pdf.clone()));
    }
    s.shell_ui.open_file_previews.values().find_map(|p| {
        if let Some(PreviewImage::Pdf(pdf)) = p.image.as_ref()
            && pdf.doc_id() == doc_id
        {
            Some((p.workspace_id.clone(), p.path.clone(), pdf.clone()))
        } else {
            None
        }
    })
}

fn find_pdf_by_id(s: &AppState, doc_id: u64) -> Option<PdfPreview> {
    find_pdf_meta_by_id(s, doc_id).map(|(_, _, p)| p)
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

/// Captures the active PDF's page, zoom, scroll, and edit-bar state before an automatic reload
/// (for example after an agent edits the file on disk).
pub(crate) fn remember_pose(s: &mut AppState, path: &str, doc_id: u64) {
    let Some(view) = s.preview_ui.pdf.docs.get(&doc_id) else {
        return;
    };
    let pose = SavedPose {
        current_page: view.current_page,
        zoom_mode: view.zoom_mode,
        zoom: view.zoom,
        scroll: view.scroll.pos(),
        editing: view.editing,
    };
    s.preview_ui.pdf.saved_poses.insert(path.to_owned(), pose);
}

/// Handles `cowork/workspace/fileChanged` for an open PDF preview.
///
/// Returns `true` when the change was consumed (our own save echo, or a dirty PDF marked stale so
/// unsaved edits are preserved), or `false` when the caller should reload the preview from disk.
pub(crate) fn handle_external_change(
    s: &mut AppState,
    path: &str,
    incoming: Option<&FileChangeVersion>,
) -> bool {
    if let Some(ver) = incoming
        && let Some((saved_path, saved_ver)) = s.preview_ui.pdf.last_saved_version.as_ref()
        && saved_path == path
        && saved_ver == ver
    {
        return true;
    }
    let Some(preview) = active_pdf_preview(s) else {
        return false;
    };
    if let Some(view) = s.preview_ui.pdf.docs.get_mut(&preview.doc_id())
        && (view.dirty() || view.saving)
    {
        view.stale = true;
        if view.saving {
            view.pending_external_version = Some(incoming.cloned());
        }
        return true;
    }
    false
}

/// Applies the result of `NativeCommand::SavePdfPreview`.
pub(crate) fn apply_saved(
    s: &mut AppState,
    request_id: String,
    doc_id: u64,
    path: String,
    result: Result<FileChangeVersion, String>,
) {
    let mut next_leave = None;
    {
        let Some(view) = s.preview_ui.pdf.docs.get_mut(&doc_id) else {
            return;
        };
        if view.pending_save_req.as_deref() != Some(request_id.as_str()) {
            return;
        }
        view.pending_save_req = None;
        let saved_mark = view.pending_save_mark.take();
        let pending_external = view.pending_external_version.take();
        view.saving = false;
        match result {
            Ok(version) => {
                if let Some(mark) = saved_mark {
                    view.saved_mark = mark;
                }
                view.file_version = Some(version.clone());
                view.stale = match pending_external {
                    None => false,
                    Some(Some(ref v)) if v == &version => false,
                    Some(_) => true,
                };
                view.save_error = None;
                view.save_conflict = false;
                if !view.dirty() {
                    next_leave = view.pending_leave.take();
                }
                s.preview_ui.pdf.last_saved_version = Some((path, version));
            }
            Err(err) => {
                view.pending_leave = None;
                view.save_conflict = err.starts_with("conflict:");
                view.save_error = Some(err.strip_prefix("conflict:").unwrap_or(&err).trim().into());
            }
        }
    }
    if let Some(action) = next_leave {
        s.dispatch(action);
    }
}

impl AppState {
    pub(crate) fn defer_pdf_navigation(&mut self, action: &Action) -> bool {
        let Some(preview) = active_pdf_preview(self) else {
            return false;
        };
        let Some(view) = self.preview_ui.pdf.docs.get_mut(&preview.doc_id()) else {
            return false;
        };
        if view.dirty() || view.saving {
            view.pending_leave = Some(action.clone());
            return true;
        }
        view.pending_leave = None;
        false
    }
}

fn discard_pdf_edits_and_leave(s: &mut AppState, doc_id: u64) {
    let next = if let Some(view) = s.preview_ui.pdf.docs.get_mut(&doc_id) {
        if view.saving {
            return;
        }
        view.edit = None;
        view.display_doc = view.base_doc.clone();
        view.selected_annot = None;
        view.stale = false;
        view.pending_external_version = None;
        view.save_error = None;
        view.save_conflict = false;
        view.pending_leave.take()
    } else {
        None
    };
    if let Some(action) = next {
        s.dispatch(action);
    }
}

/// Synchronizes ephemeral PDF view entries with open previews: prunes closed documents (freeing
/// cached tiles, GPU scenes, OCR jobs, and searches) and ensures the active PDF has a `PdfDocView`
/// ready before its first frame without spawning worker threads until layout or poll runs.
pub(crate) fn sync_open(s: &mut AppState) {
    if !s.preview_ui.pdf.docs.is_empty() {
        let live = live_pdf_ids(s);
        s.preview_ui.pdf.prune_closed_docs(&live);
    }
    if let Some((path, preview)) = active_pdf_with_path(s) {
        let pose = s.preview_ui.pdf.saved_poses.remove(&path);
        let view = ensure_view_mut(s, &preview);
        if let Some(pose) = pose {
            view.apply_pose(pose);
        }
    }
}

/// Drains newly landed Darkline tiles, GPU scenes, OCR events, background page sizes, scroll
/// syncs, and search hits. Returns `true` only when visible PDF state changed.
pub(crate) fn poll(s: &mut AppState, tx: &mut Tx) -> bool {
    let active = active_pdf_preview(s);
    let has_gpu_landed = s
        .preview_ui
        .pdf
        .gpu
        .as_ref()
        .is_some_and(PdfGpuScenes::take_landed);
    if active.is_none()
        && s.preview_ui.pdf.docs.is_empty()
        && !s.preview_ui.pdf.landed.load(Ordering::Acquire)
        && !has_gpu_landed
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
    let scene_mode = s.scene_mode;
    let landed = s.preview_ui.pdf.landed.swap(false, Ordering::AcqRel) || has_gpu_landed;
    let mut changed = false;
    let mut jump_to_hit = None;
    let mut needs_sync = landed || s.preview_ui.pdf.active_doc != Some(doc_id);

    let ocr_poll = s
        .preview_ui
        .pdf
        .ocr
        .as_mut()
        .map(PdfOcr::poll)
        .unwrap_or_default();
    if ocr_poll.changed {
        changed = true;
    }

    if let Some(view) = s.preview_ui.pdf.docs.get_mut(&doc_id) {
        if ocr_poll.text_added_docs.contains(&view.render_id())
            && !view.search.query.trim().is_empty()
        {
            let q = view.search.query.clone();
            let start = view.current_page;
            let doc = view.display_doc.clone();
            view.search.start(doc, q, start, waker.clone());
            changed = true;
        }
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
        changed |= s
            .preview_ui
            .pdf
            .sync_doc(&preview, waker.as_ref(), scene_mode, tx);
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

fn refresh_overlay(
    s: &mut AppState,
    doc_id: u64,
    pairs: &[(usize, usize)],
    redrawn: &HashSet<usize>,
    relayout: bool,
    tx: &mut Tx,
) -> Result<(), String> {
    let Some(preview) = find_pdf_by_id(s, doc_id) else {
        return Ok(());
    };
    let waker = waker_for(s);
    let scene_mode = s.scene_mode;
    let (old_id, new_id) = {
        let view = ensure_view_mut(s, &preview);
        let Some(edit) = view.edit.as_ref() else {
            return Ok(());
        };
        let next_doc = if edit.has_overlay() {
            let overlay = edit
                .overlay()
                .map_err(|e| format!("Could not update PDF preview: {e}"))?;
            view.base_doc
                .with_overlay(overlay)
                .map_err(|e| format!("Could not apply PDF overlay: {e}"))?
        } else {
            view.base_doc.clone()
        };
        for &(old_p, new_p) in pairs {
            if let Some(ocr) = view.display_doc.ocr_page(old_p) {
                let _ = next_doc.set_ocr(new_p, (*ocr).clone());
            }
        }
        let old_id = view.render_id();
        let new_id = next_doc.id();
        view.display_doc = next_doc;
        view.links_cache.clear();
        if relayout {
            let (raw, exact) = view.display_doc.page_sizes_quick(&[view.current_page]);
            view.sizes = Arc::new(raw.into_iter().map(sanitize_size).collect());
            view.current_page = view.current_page.min(view.sizes.len().saturating_sub(1));
            view.ref_page = view.current_page;
            if exact {
                view.sizes_rx = None;
                view.sizes_worker.clear_pending();
            } else {
                view.request_sizes(waker.clone());
            }
            view.relayout();
        }
        if !view.search.query.trim().is_empty() {
            let q = view.search.query.clone();
            let start = view.current_page;
            let doc = view.display_doc.clone();
            view.search.start(doc, q, start, waker.clone());
        }
        view.save_error = None;
        view.save_conflict = false;
        (old_id, new_id)
    };

    if old_id != new_id {
        if let Some(r) = s.preview_ui.pdf.renderer.as_ref() {
            r.replace_doc(old_id, new_id, pairs);
        }
        if let Some(g) = s.preview_ui.pdf.gpu.as_ref() {
            g.replace_doc(old_id, new_id, pairs, redrawn);
        }
        if let Some(o) = s.preview_ui.pdf.ocr.as_mut() {
            o.carry(old_id, new_id, pairs);
        }
    }
    s.preview_ui
        .pdf
        .sync_doc(&preview, waker.as_ref(), scene_mode, tx);
    Ok(())
}

fn apply_text_markup(s: &mut AppState, doc_id: u64, kind: TextMarkKind, tx: &mut Tx) {
    let Some((_, path, preview)) = find_pdf_meta_by_id(s, doc_id) else {
        return;
    };
    let (sel, color) = {
        let view = ensure_view_mut(s, &preview);
        let Some(sel) = view.selection.filter(|s| !s.is_empty()) else {
            return;
        };
        (sel, MARKUP_RGB[view.color_idx % MARKUP_RGB.len()])
    };
    let (a, b) = sel.range();
    let mut ops = Vec::new();
    let mut redrawn = HashSet::new();
    let (page_count, display_doc) = {
        let view = ensure_view_mut(s, &preview);
        (view.sizes.len(), view.display_doc.clone())
    };
    for page in a.page..=b.page.min(page_count.saturating_sub(1)) {
        let Ok(tp) = display_doc.text_page(page) else {
            continue;
        };
        let Some(range) = sel.page_range(page, tp.chars.len()) else {
            continue;
        };
        let rects: Vec<[f64; 4]> = tp
            .range_rects(range)
            .into_iter()
            .filter(|r| !r.is_empty())
            .map(|r| [r.x0 as f64, r.y0 as f64, r.x1 as f64, r.y1 as f64])
            .collect();
        if rects.is_empty() {
            continue;
        }
        let (shape, opacity, width) = match kind {
            TextMarkKind::Highlight => (Shape::Highlight(rects), 0.4, 2.0),
            TextMarkKind::Underline => (Shape::Underline(rects), 1.0, 1.5),
            TextMarkKind::StrikeOut => (Shape::StrikeOut(rects), 1.0, 1.5),
        };
        let (id, date) = annots::stamp();
        ops.push(Op::AddMarkup {
            page,
            markup: Markup {
                shape,
                color,
                opacity,
                width,
                ..Markup::default()
            },
            id,
            date,
        });
        redrawn.insert(page);
    }
    if ops.is_empty() {
        return;
    }
    let res = {
        let view = ensure_view_mut(s, &preview);
        view.ensure_edit(Some(std::path::Path::new(&path)))
            .and_then(|ed| {
                if ops.len() == 1 {
                    ed.apply(ops.into_iter().next().expect("one op"))
                        .map(|_| ())
                        .map_err(|e| e.to_string())
                } else {
                    ed.apply_batch(ops).map_err(|e| e.to_string())
                }
            })
    };
    match res {
        Ok(()) => {
            ensure_view_mut(s, &preview).selection = None;
            let pairs: Vec<(usize, usize)> = (0..page_count)
                .filter(|p| !redrawn.contains(p))
                .map(|p| (p, p))
                .collect();
            if let Err(err) = refresh_overlay(s, doc_id, &pairs, &redrawn, false, tx) {
                ensure_view_mut(s, &preview).save_error = Some(err);
            }
        }
        Err(err) => {
            ensure_view_mut(s, &preview).save_error = Some(err);
        }
    }
}

fn add_note_at(s: &mut AppState, doc_id: u64, page: usize, pt: Point, tx: &mut Tx) {
    let Some((_, path, preview)) = find_pdf_meta_by_id(s, doc_id) else {
        return;
    };
    let (color, page_count) = {
        let view = ensure_view_mut(s, &preview);
        (
            MARKUP_RGB[view.color_idx % MARKUP_RGB.len()],
            view.sizes.len(),
        )
    };
    let (id, date) = annots::stamp();
    let op = Op::AddMarkup {
        page,
        markup: Markup {
            shape: Shape::Note([pt.x as f64, pt.y as f64]),
            color,
            opacity: 1.0,
            width: 1.0,
            contents: Some(String::new()),
            ..Markup::default()
        },
        id,
        date,
    };
    let res = {
        let view = ensure_view_mut(s, &preview);
        view.ensure_edit(Some(std::path::Path::new(&path)))
            .and_then(|ed| ed.apply(op).map_err(|e| e.to_string()))
    };
    match res {
        Ok(_) => {
            let mut redrawn = HashSet::new();
            redrawn.insert(page);
            let pairs: Vec<(usize, usize)> = (0..page_count)
                .filter(|p| *p != page)
                .map(|p| (p, p))
                .collect();
            if let Err(err) = refresh_overlay(s, doc_id, &pairs, &redrawn, false, tx) {
                ensure_view_mut(s, &preview).save_error = Some(err);
                return;
            }
            let last_annot = ensure_view_mut(s, &preview)
                .display_doc
                .annots(page)
                .iter()
                .rev()
                .find(|a| a.note())
                .cloned();
            if let Some(a) = last_annot {
                let view = ensure_view_mut(s, &preview);
                view.tool = PdfTool::Select;
                view.selected_annot = Some(SelectedAnnot {
                    page,
                    annot_index: a.index,
                    subtype: a.subtype.clone(),
                    author: a.author.clone(),
                });
                s.preview_ui.pdf.annot_edit = TextEdit::default();
                s.preview_ui.pdf.annot_edit.focused = true;
            }
        }
        Err(err) => {
            ensure_view_mut(s, &preview).save_error = Some(err);
        }
    }
}

fn select_annot(s: &mut AppState, doc_id: u64, page: usize, annot_index: usize) {
    let Some(preview) = find_pdf_by_id(s, doc_id) else {
        return;
    };
    let found = {
        let view = ensure_view_mut(s, &preview);
        view.display_doc
            .annots(page)
            .iter()
            .find(|a| a.index == annot_index)
            .cloned()
    };
    if let Some(a) = found {
        ensure_view_mut(s, &preview).selected_annot = Some(SelectedAnnot {
            page,
            annot_index: a.index,
            subtype: a.subtype.clone(),
            author: a.author.clone(),
        });
        s.preview_ui.pdf.annot_edit = TextEdit::new(a.contents.unwrap_or_default());
    }
}

fn commit_annot_contents(s: &mut AppState, doc_id: u64, tx: &mut Tx) {
    let Some((_, path, preview)) = find_pdf_meta_by_id(s, doc_id) else {
        return;
    };
    let Some(sel) = ensure_view_mut(s, &preview).selected_annot.clone() else {
        return;
    };
    let text_val = s.preview_ui.pdf.annot_edit.text.clone();
    let page_count = ensure_view_mut(s, &preview).sizes.len();
    let res = {
        let view = ensure_view_mut(s, &preview);
        view.ensure_edit(Some(std::path::Path::new(&path)))
            .and_then(|ed| {
                let r = annots::at(ed, sel.page, sel.annot_index)
                    .ok_or_else(|| "Annotation no longer exists.".to_string())?;
                let list = annots::list(ed, sel.page).map_err(|e| e.to_string())?;
                let mut markup = list
                    .into_iter()
                    .find(|item| item.annot == r)
                    .and_then(|item| item.markup)
                    .ok_or_else(|| "This annotation type cannot be edited inline.".to_string())?;
                markup.contents = if text_val.is_empty() {
                    None
                } else {
                    Some(text_val)
                };
                let (_, date) = annots::stamp();
                ed.apply(Op::EditMarkup {
                    page: sel.page,
                    annot: r,
                    markup,
                    date,
                })
                .map(|_| ())
                .map_err(|e| e.to_string())
            })
    };
    match res {
        Ok(()) => {
            let mut redrawn = HashSet::new();
            redrawn.insert(sel.page);
            let pairs: Vec<(usize, usize)> = (0..page_count)
                .filter(|p| *p != sel.page)
                .map(|p| (p, p))
                .collect();
            if let Err(err) = refresh_overlay(s, doc_id, &pairs, &redrawn, false, tx) {
                ensure_view_mut(s, &preview).save_error = Some(err);
            } else {
                s.preview_ui.pdf.annot_edit.focused = false;
                tx.focus(scroll_key(doc_id), false);
            }
        }
        Err(err) => {
            ensure_view_mut(s, &preview).save_error = Some(err);
        }
    }
}

fn delete_selected_annot(s: &mut AppState, doc_id: u64, tx: &mut Tx) {
    let Some((_, path, preview)) = find_pdf_meta_by_id(s, doc_id) else {
        return;
    };
    let Some(sel) = ensure_view_mut(s, &preview).selected_annot.clone() else {
        return;
    };
    let page_count = ensure_view_mut(s, &preview).sizes.len();
    let res = {
        let view = ensure_view_mut(s, &preview);
        view.ensure_edit(Some(std::path::Path::new(&path)))
            .and_then(|ed| {
                let r = annots::at(ed, sel.page, sel.annot_index)
                    .ok_or_else(|| "Annotation no longer exists.".to_string())?;
                ed.apply(Op::DeleteAnnots {
                    items: vec![(sel.page, r)],
                })
                .map(|_| ())
                .map_err(|e| e.to_string())
            })
    };
    match res {
        Ok(()) => {
            ensure_view_mut(s, &preview).selected_annot = None;
            s.preview_ui.pdf.annot_edit = TextEdit::default();
            let mut redrawn = HashSet::new();
            redrawn.insert(sel.page);
            let pairs: Vec<(usize, usize)> = (0..page_count)
                .filter(|p| *p != sel.page)
                .map(|p| (p, p))
                .collect();
            if let Err(err) = refresh_overlay(s, doc_id, &pairs, &redrawn, false, tx) {
                ensure_view_mut(s, &preview).save_error = Some(err);
            }
        }
        Err(err) => {
            ensure_view_mut(s, &preview).save_error = Some(err);
        }
    }
}

fn rotate_current_page(s: &mut AppState, doc_id: u64, tx: &mut Tx) {
    let Some((_, path, preview)) = find_pdf_meta_by_id(s, doc_id) else {
        return;
    };
    let (page, page_count) = {
        let view = ensure_view_mut(s, &preview);
        (view.current_page, view.sizes.len())
    };
    let res = {
        let view = ensure_view_mut(s, &preview);
        view.ensure_edit(Some(std::path::Path::new(&path)))
            .and_then(|ed| {
                ed.apply(Op::Rotate {
                    pages: vec![page],
                    degrees: 90,
                    absolute: false,
                })
                .map(|_| ())
                .map_err(|e| e.to_string())
            })
    };
    match res {
        Ok(()) => {
            let mut redrawn = HashSet::new();
            redrawn.insert(page);
            let pairs: Vec<(usize, usize)> = (0..page_count)
                .filter(|p| *p != page)
                .map(|p| (p, p))
                .collect();
            if let Err(err) = refresh_overlay(s, doc_id, &pairs, &redrawn, true, tx) {
                ensure_view_mut(s, &preview).save_error = Some(err);
            }
        }
        Err(err) => {
            ensure_view_mut(s, &preview).save_error = Some(err);
        }
    }
}

fn delete_current_page(s: &mut AppState, doc_id: u64, tx: &mut Tx) {
    let Some((_, path, preview)) = find_pdf_meta_by_id(s, doc_id) else {
        return;
    };
    let (page, page_count) = {
        let view = ensure_view_mut(s, &preview);
        (view.current_page, view.sizes.len())
    };
    if page_count <= 1 {
        return;
    }
    let res = {
        let view = ensure_view_mut(s, &preview);
        view.ensure_edit(Some(std::path::Path::new(&path)))
            .and_then(|ed| {
                let kept: Vec<Pick> = ed
                    .picks()
                    .into_iter()
                    .enumerate()
                    .filter(|(i, _)| *i != page)
                    .map(|(_, p)| p)
                    .collect();
                ed.apply(Op::SetPages {
                    picks: kept,
                    options: Default::default(),
                })
                .map(|_| ())
                .map_err(|e| e.to_string())
            })
    };
    match res {
        Ok(()) => {
            let view = ensure_view_mut(s, &preview);
            view.selected_annot = None;
            view.selection = None;
            let pairs: Vec<(usize, usize)> = (0..page_count)
                .filter(|&i| i != page)
                .map(|i| (i, if i > page { i - 1 } else { i }))
                .collect();
            if let Err(err) = refresh_overlay(s, doc_id, &pairs, &HashSet::new(), true, tx) {
                ensure_view_mut(s, &preview).save_error = Some(err);
            }
        }
        Err(err) => {
            ensure_view_mut(s, &preview).save_error = Some(err);
        }
    }
}

fn undo_or_redo(s: &mut AppState, doc_id: u64, redo: bool, tx: &mut Tx) {
    let Some(preview) = find_pdf_by_id(s, doc_id) else {
        return;
    };
    let res = {
        let view = ensure_view_mut(s, &preview);
        let Some(ed) = view.edit.as_mut() else {
            return;
        };
        if redo {
            if !ed.can_redo() {
                return;
            }
            ed.redo().map_err(|e| e.to_string())
        } else {
            if !ed.can_undo() {
                return;
            }
            ed.undo().map_err(|e| e.to_string())
        }
    };
    match res {
        Ok(()) => {
            let view = ensure_view_mut(s, &preview);
            view.selected_annot = None;
            view.selection = None;
            let n = view.sizes.len();
            let redrawn: HashSet<usize> = (0..n).collect();
            if let Err(err) = refresh_overlay(s, doc_id, &[], &redrawn, true, tx) {
                ensure_view_mut(s, &preview).save_error = Some(err);
            }
        }
        Err(err) => {
            ensure_view_mut(s, &preview).save_error = Some(err);
        }
    }
}

fn save_pdf(s: &mut AppState, doc_id: u64, force: bool) {
    let Some((workspace_id, path, preview)) = find_pdf_meta_by_id(s, doc_id) else {
        return;
    };
    let Some(workspace_root) = s.workspace_path(&workspace_id) else {
        ensure_view_mut(s, &preview).save_error = Some("Workspace is not available.".into());
        return;
    };
    let (doc, save_mark, expected_version) = {
        let view = ensure_view_mut(s, &preview);
        if view.saving || (!view.dirty() && !force) {
            return;
        }
        let Some(ed) = view.edit.as_ref() else {
            return;
        };
        (
            PdfSaveDoc::new(ed.clone()),
            ed.state_mark(),
            view.file_version.clone(),
        )
    };
    let request_id = s.next_tag("pdf-save");
    {
        let view = ensure_view_mut(s, &preview);
        view.saving = true;
        view.save_error = None;
        view.save_conflict = false;
        view.pending_save_req = Some(request_id.clone());
        view.pending_save_mark = Some(save_mark);
        view.pending_external_version = None;
    }
    s.send_native(NativeCommand::SavePdfPreview {
        request_id,
        doc_id,
        workspace_id,
        workspace_root,
        path,
        expected_version,
        doc,
        force,
    });
}

fn reload_pdf_discarding_edits(s: &mut AppState, doc_id: u64) {
    let Some((workspace_id, path, preview)) = find_pdf_meta_by_id(s, doc_id) else {
        return;
    };
    remember_pose(s, &path, doc_id);
    if let Some(view) = s.preview_ui.pdf.docs.get_mut(&preview.doc_id()) {
        view.stale = false;
        view.pending_external_version = None;
        view.edit = None;
        view.selected_annot = None;
        view.pending_leave = None;
    }
    s.refresh_editor_preview(&workspace_id, &path);
}

fn run_ocr_current_page(s: &mut AppState, doc_id: u64) {
    let Some(preview) = find_pdf_by_id(s, doc_id) else {
        return;
    };
    let waker = waker_for(s);
    let (doc, page) = {
        let view = ensure_view_mut(s, &preview);
        (view.display_doc.clone(), view.current_page)
    };
    s.preview_ui
        .pdf
        .ensure_ocr(waker.as_ref())
        .recognize_page(&doc, page);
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
        let doc = view.display_doc.clone();
        let hits = view.search.ensure_resolved(&doc, page);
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
    let scene_mode = s.scene_mode;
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
    s.preview_ui
        .pdf
        .sync_doc(&preview, waker.as_ref(), scene_mode, tx);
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
    let scene_mode = s.scene_mode;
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
    s.preview_ui
        .pdf
        .sync_doc(&preview, waker.as_ref(), scene_mode, tx);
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
    let (doc, layout, was_selecting, tool) = {
        let view = ensure_view_mut(s, &preview);
        (
            view.display_doc.clone(),
            view.layout.clone(),
            view.selecting,
            view.tool,
        )
    };
    if layout.is_empty() {
        return;
    }
    let world_pt = Point::new(d.x, d.y);
    let (page, pt) = layout.to_page(world_pt);
    let page_rect = layout
        .page_rect(page)
        .inflate(SELECT_HIT_SLACK, SELECT_HIT_SLACK);

    if tool == PdfTool::Note {
        if d.phase == Phase::Up && page_rect.contains(world_pt) {
            add_note_at(s, doc_id, page, pt, tx);
        }
        return;
    }

    match d.phase {
        Phase::Down => {
            tx.focus(scroll_key(doc_id), false);
            if !page_rect.contains(world_pt) {
                let view = ensure_view_mut(s, &preview);
                let had = view.selection.take().is_some() || view.selected_annot.take().is_some();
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
                if let Some(annot) = doc.annot_at(page, [pt.x, pt.y])
                    && !annot.is_media()
                {
                    select_annot(s, doc_id, page, annot.index);
                    return;
                }
                ensure_view_mut(s, &preview).selected_annot = None;
                let target = ensure_view_mut(s, &preview).link_at(page, pt);
                if let Some(target) = target {
                    follow_link(s, doc_id, target, tx);
                    return;
                }
            }
            if let Some(sel) = selection
                && !sel.is_empty()
            {
                ensure_view_mut(s, &preview).selected_annot = None;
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
            let (cur, count) = {
                let view = ensure_view_mut(s, &preview);
                (view.current_page, view.sizes.len())
            };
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
    let view = ensure_view_mut(s, &preview);
    if view.layout.is_empty() {
        tx.live_only();
        return;
    }
    let world_pt = Point::new(p.x, p.y);
    let (page, pt) = view.layout.to_page(world_pt);
    let over_link = if view.layout.page_rect(page).contains(world_pt) {
        view.link_at(page, pt).is_some_and(|t| {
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
            let view = ensure_view_mut(s, &preview);
            if view.search.query != query {
                let start = view.current_page;
                let doc = view.display_doc.clone();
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
    let view = ensure_view_mut(s, &preview);
    let start = view.current_page;
    let doc = view.display_doc.clone();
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
    let view = s.preview_ui.pdf.docs.get(&doc_id);
    let has_pending_leave = view.is_some_and(|v| v.pending_leave.is_some());
    let (
        display_doc,
        count,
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
        editing,
        tool,
        color_idx,
        dirty,
        can_undo,
        can_redo,
        saving,
        stale,
        save_error,
        save_conflict,
        has_selection,
        selected_annot,
    ) = if let Some(v) = view {
        let count = v.sizes.len();
        (
            v.display_doc.clone(),
            count,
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
            v.editing,
            v.tool,
            v.color_idx,
            v.dirty(),
            v.can_undo(),
            v.can_redo(),
            v.saving,
            v.stale,
            v.save_error.clone(),
            v.save_conflict,
            v.selection.is_some_and(|sel| !sel.is_empty()),
            v.selected_annot.clone(),
        )
    } else {
        let count = pdf.page_count();
        let layout = PdfLayout::compute(
            Arc::clone(&pdf.sizes),
            PdfZoomMode::FitWidth,
            1.0,
            0,
            DEFAULT_VIEWPORT,
            1.0,
        );
        (
            pdf.doc.clone(),
            count,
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
            false,
            PdfTool::Select,
            0,
            false,
            false,
            false,
            false,
            false,
            None,
            false,
            false,
            None,
        )
    };
    let render_id = display_doc.id();
    let layers = display_doc.layer_generation();
    let find_open = s.preview_ui.pdf.find_open;
    let ocr_state = s
        .preview_ui
        .pdf
        .ocr
        .as_ref()
        .and_then(|o| o.state(render_id, current));
    let ocr_running = matches!(ocr_state, Some(OcrState::Running));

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

    let mut toolbar = row()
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
        );

    if ocr_running {
        toolbar = toolbar.child(
            text("OCR…")
                .key("pdf-ocr-status")
                .font(t.caption)
                .color(t.text_muted)
                .px(6.0),
        );
    }

    toolbar = toolbar
        .child(el().grow(1.0))
        .child(
            ToolbarButton::new(&chat_icons::PENCIL, "Annotate and edit PDF")
                .muted(true)
                .toggled(editing || dirty)
                .on_click(move |s: &mut AppState| {
                    if let Some(preview) = find_pdf_by_id(s, doc_id) {
                        let v = ensure_view_mut(s, &preview);
                        v.editing = !v.editing;
                        if !v.editing {
                            v.tool = PdfTool::Select;
                        }
                    }
                })
                .build(k, t)
                .key("pdf-edit-toggle"),
        )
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
    let cursor = if tool == PdfTool::Note {
        Cursor::Crosshair
    } else if over_link {
        Cursor::Pointer
    } else {
        Cursor::Text
    };

    let mut world = el()
        .key(format!("pdf-pages-{doc_id}"))
        .w(layout.width)
        .h(layout.height)
        .cursor(cursor)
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

        let pk = preview_key(render_id, page_idx, layout.sizes[page_idx], layers);
        if let Some(shown) = s.preview_ui.pdf.tiles.get(&pk) {
            sheet = sheet.child(paint_shown(
                el().key("preview")
                    .absolute(0.0, 0.0)
                    .size(r.width(), r.height()),
                shown,
            ));
        } else if page_idx == 0 && render_id == doc_id && pk == pdf.initial_preview.key {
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
                tk.doc == render_id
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

        if !s.scene_mode
            && s.preview_ui
                .pdf
                .gpu
                .as_ref()
                .is_some_and(|g| g.has(render_id, page_idx))
        {
            sheet = sheet.child(
                pdf_gpu::effect_slot(render_id, page_idx)
                    .key("gpu")
                    .absolute(0.0, 0.0)
                    .size(r.width(), r.height()),
            );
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
                && let Ok(tp) = display_doc.text_page(page_idx)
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

        // Sticky-note markers (`/Text`) drawn at a fixed screen size because `no_zoom` is false
        // on tile and GPU renders.
        let annots = display_doc.annots(page_idx);
        for annot in annots.iter().filter(|a| a.note() && a.reply_to.is_none()) {
            let ax = (annot.rect[0] * z).clamp(0.0, (r.width() - NOTE_MARKER_SIZE).max(0.0));
            let ay = (annot.rect[1] * z).clamp(0.0, (r.height() - NOTE_MARKER_SIZE).max(0.0));
            let is_selected = selected_annot
                .as_ref()
                .is_some_and(|sa| sa.page == page_idx && sa.annot_index == annot.index);
            let fill = annot_marker_color(annot.color, t.pdf_markup_colors[0]);
            let mut pin = el()
                .key(format!("pdf-note-{page_idx}-{}", annot.index))
                .absolute(ax, ay)
                .size(NOTE_MARKER_SIZE, NOTE_MARKER_SIZE)
                .radius(4.0)
                .fill(fill)
                .center()
                .cursor(Cursor::Pointer)
                .role("button")
                .label(annot.contents.as_deref().unwrap_or("PDF note"))
                .child(icon(&chat_icons::MESSAGE_SQUARE, 11.0).color(Color::BLACK.alpha(0.75)));
            if is_selected {
                pin = pin.outline(2.0, 1.0, t.accent);
            } else {
                pin = pin.outline(1.0, 0.0, Color::BLACK.alpha(0.2));
            }
            let a_idx = annot.index;
            pin = pin.on_press(move |s: &mut AppState| select_annot(s, doc_id, page_idx, a_idx));
            sheet = sheet.child(pin);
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
            let scene_mode = s.scene_mode;
            s.preview_ui.pdf.last_dpr = dpr;
            let (resized, first, pending_scroll) = {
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
                (resized, first, view.pending_scroll.take())
            };
            if let Some([sx, sy]) = pending_scroll {
                tx.scroll_to_instant(scroll_key(doc_id), sx, sy);
            }
            if resized || first {
                let waker = waker_for(s);
                let synced = s
                    .preview_ui
                    .pdf
                    .sync_doc(&preview, waker.as_ref(), scene_mode, tx);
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
            if e.is_command('s') && !both_cmd_ctrl && !e.mods.alt && !e.mods.shift {
                if s.preview_ui
                    .pdf
                    .docs
                    .get(&doc_id)
                    .is_some_and(|v| v.dirty() && !v.saving)
                {
                    save_pdf(s, doc_id, false);
                    return true;
                }
                return false;
            }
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
                if let Some(view) = s.preview_ui.pdf.docs.get_mut(&doc_id) {
                    if view.selected_annot.take().is_some() {
                        s.preview_ui.pdf.annot_edit.focused = false;
                        tx.focus(scroll_key(doc_id), false);
                        return true;
                    }
                    if view.tool != PdfTool::Select {
                        view.tool = PdfTool::Select;
                        return true;
                    }
                    if view.selection.take().is_some() {
                        return true;
                    }
                }
                return false;
            }
            if tx.text_focused() {
                return false;
            }
            if e.is_command('z') && !both_cmd_ctrl && !e.mods.alt {
                if s.preview_ui.pdf.docs.get(&doc_id).is_some_and(|v| {
                    if e.mods.shift {
                        v.can_redo()
                    } else {
                        v.can_undo()
                    }
                }) {
                    undo_or_redo(s, doc_id, e.mods.shift, tx);
                    return true;
                }
                return false;
            }
            if !cfg!(target_os = "macos")
                && e.is_command('y')
                && !both_cmd_ctrl
                && !e.mods.alt
                && !e.mods.shift
                && s.preview_ui
                    .pdf
                    .docs
                    .get(&doc_id)
                    .is_some_and(PdfDocView::can_redo)
            {
                undo_or_redo(s, doc_id, true, tx);
                return true;
            }
            if matches!(e.key, Key::Backspace | Key::Delete)
                && s.preview_ui
                    .pdf
                    .docs
                    .get(&doc_id)
                    .is_some_and(|v| v.selected_annot.is_some())
            {
                delete_selected_annot(s, doc_id, tx);
                return true;
            }
            if e.is_command('c') && !e.mods.shift && !e.mods.alt {
                if let Some(view) = s.preview_ui.pdf.docs.get(&doc_id)
                    && let Some(sel) = view.selection
                    && !sel.is_empty()
                {
                    if let Ok(copied) = view.display_doc.selection_text(&sel) {
                        tx.copy(copied);
                    }
                    return true;
                }
                return false;
            }
            if e.is_command('a') && !e.mods.shift && !e.mods.alt {
                if let Some(preview) = find_pdf_by_id(s, doc_id) {
                    let view = ensure_view_mut(s, &preview);
                    let n = view.sizes.len();
                    if n > 0
                        && let Ok(last_tp) = view.display_doc.text_page(n - 1)
                    {
                        let end = TextPos::new(n - 1, last_tp.chars.len());
                        view.selection = Some(Selection {
                            anchor_start: TextPos::new(0, 0),
                            anchor_end: TextPos::new(0, 0),
                            focus: end,
                            granularity: Granularity::Char,
                        });
                        return true;
                    }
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

    if editing || dirty || stale || save_error.is_some() {
        let mut swatches = row().gap(4.0).px(4.0).center_y();
        for (idx, swatch_color) in t.pdf_markup_colors.iter().copied().enumerate() {
            let selected = idx == color_idx % MARKUP_RGB.len();
            let mut dot = el()
                .key(format!("pdf-color-{idx}"))
                .size(14.0, 14.0)
                .radius(7.0)
                .fill(swatch_color)
                .cursor(Cursor::Pointer)
                .role("button")
                .label(format!("Markup color {}", MARKUP_NAMES[idx]))
                .on_press(move |s: &mut AppState| {
                    if let Some(preview) = find_pdf_by_id(s, doc_id) {
                        ensure_view_mut(s, &preview).color_idx = idx;
                    }
                });
            if selected {
                dot = dot.outline(2.0, 1.0, t.text_base);
            }
            swatches = swatches.child(dot);
        }

        let edit_bar = row()
            .key("pdf-edit-bar")
            .w_full()
            .px(8.0)
            .py(4.0)
            .gap(2.0)
            .center_y()
            .fill(t.panel_bg)
            .child(
                ToolbarButton::new(&ICON_HIGHLIGHT, "Highlight selected text")
                    .muted(true)
                    .disabled(!has_selection)
                    .on_click_tx(move |s, tx| {
                        apply_text_markup(s, doc_id, TextMarkKind::Highlight, tx);
                    })
                    .build(k, t)
                    .key("pdf-highlight"),
            )
            .child(
                ToolbarButton::new(&ICON_UNDERLINE, "Underline selected text")
                    .muted(true)
                    .disabled(!has_selection)
                    .on_click_tx(move |s, tx| {
                        apply_text_markup(s, doc_id, TextMarkKind::Underline, tx);
                    })
                    .build(k, t)
                    .key("pdf-underline"),
            )
            .child(
                ToolbarButton::new(&ICON_STRIKE, "Strike through selected text")
                    .muted(true)
                    .disabled(!has_selection)
                    .on_click_tx(move |s, tx| {
                        apply_text_markup(s, doc_id, TextMarkKind::StrikeOut, tx);
                    })
                    .build(k, t)
                    .key("pdf-strikeout"),
            )
            .child(
                ToolbarButton::new(&chat_icons::MESSAGE_SQUARE, "Add note (click page)")
                    .muted(true)
                    .toggled(tool == PdfTool::Note)
                    .on_click(move |s: &mut AppState| {
                        if let Some(preview) = find_pdf_by_id(s, doc_id) {
                            let v = ensure_view_mut(s, &preview);
                            v.tool = if v.tool == PdfTool::Note {
                                PdfTool::Select
                            } else {
                                PdfTool::Note
                            };
                        }
                    })
                    .build(k, t)
                    .key("pdf-note-tool"),
            )
            .child(swatches)
            .child(
                ToolbarButton::new(&ICON_ROTATE_CW, "Rotate page 90° clockwise")
                    .muted(true)
                    .on_click_tx(move |s, tx| rotate_current_page(s, doc_id, tx))
                    .build(k, t)
                    .key("pdf-rotate"),
            )
            .child(
                ToolbarButton::new(&shell_icons::TRASH, "Delete current page")
                    .muted(true)
                    .disabled(count <= 1)
                    .on_click_tx(move |s, tx| delete_current_page(s, doc_id, tx))
                    .build(k, t)
                    .key("pdf-delete-page"),
            )
            .child(
                ghost_button(if ocr_running { "OCR…" } else { "OCR" })
                    .control_size(ControlSize::Small)
                    .disabled(ocr_running)
                    .on_press(move |s: &mut AppState| run_ocr_current_page(s, doc_id))
                    .build(k)
                    .key("pdf-ocr-page"),
            )
            .child(el().grow(1.0))
            .child(
                ToolbarButton::new(&ICON_UNDO, "Undo")
                    .muted(true)
                    .shortcut("cmd+z")
                    .disabled(!can_undo)
                    .on_click_tx(move |s, tx| undo_or_redo(s, doc_id, false, tx))
                    .build(k, t)
                    .key("pdf-undo"),
            )
            .child(
                ToolbarButton::new(&ICON_REDO, "Redo")
                    .muted(true)
                    .shortcut("cmd+shift+z")
                    .disabled(!can_redo)
                    .on_click_tx(move |s, tx| undo_or_redo(s, doc_id, true, tx))
                    .build(k, t)
                    .key("pdf-redo"),
            )
            .child(
                primary_button(if saving { "Saving…" } else { "Save" })
                    .control_size(ControlSize::Small)
                    .disabled(!dirty || saving)
                    .on_press(move |s: &mut AppState| save_pdf(s, doc_id, false))
                    .build(k)
                    .key("pdf-save"),
            );
        root = root.child(edit_bar).child(hairline(t));
    }

    if has_pending_leave && (dirty || saving) {
        let label = if saving {
            "Waiting for PDF save to finish…"
        } else {
            "Save your PDF edits before leaving?"
        };
        let leave_banner = col()
            .key("pdf-leave-notice")
            .w_full()
            .min_w(0.0)
            .px(10.0)
            .py(8.0)
            .gap(6.0)
            .fill(t.fill_soft)
            .child(text(label).font(t.label).color(t.text_base).wrap())
            .child(
                row()
                    .w_full()
                    .items_center()
                    .flex_wrap()
                    .gap(6.0)
                    .child(
                        secondary_button("Keep editing")
                            .control_size(ControlSize::Small)
                            .on_press(move |s: &mut AppState| {
                                if let Some(view) = s.preview_ui.pdf.docs.get_mut(&doc_id) {
                                    view.pending_leave = None;
                                }
                            })
                            .build(k)
                            .key("pdf-leave-stay"),
                    )
                    .child(
                        danger_button("Discard")
                            .control_size(ControlSize::Small)
                            .disabled(saving)
                            .on_press(move |s: &mut AppState| {
                                discard_pdf_edits_and_leave(s, doc_id);
                            })
                            .build(k)
                            .key("pdf-leave-discard"),
                    )
                    .child(
                        primary_button("Save changes")
                            .control_size(ControlSize::Small)
                            .disabled(!dirty || saving)
                            .on_press(move |s: &mut AppState| save_pdf(s, doc_id, false))
                            .build(k)
                            .key("pdf-leave-save"),
                    ),
            );
        root = root.child(leave_banner).child(hairline(t));
    }

    if stale || save_error.is_some() {
        let mut notice = row()
            .key("pdf-edit-notice")
            .w_full()
            .px(10.0)
            .py(6.0)
            .gap(8.0)
            .center_y()
            .fill(t.fill_soft);
        let msg = save_error.clone().unwrap_or_else(|| {
            "This PDF changed on disk. Reload to see external edits, or save to overwrite.".into()
        });
        let msg_color = if save_error.is_some() {
            t.danger
        } else {
            t.text_base
        };
        notice = notice.child(
            text(msg)
                .font(t.caption)
                .color(msg_color)
                .wrap()
                .grow(1.0)
                .min_w(0.0),
        );
        if stale || save_conflict {
            notice = notice.child(
                secondary_button("Reload")
                    .control_size(ControlSize::Small)
                    .on_press(move |s: &mut AppState| reload_pdf_discarding_edits(s, doc_id))
                    .build(k)
                    .key("pdf-reload"),
            );
        }
        if save_conflict {
            notice = notice.child(
                primary_button("Overwrite")
                    .control_size(ControlSize::Small)
                    .disabled(saving)
                    .on_press(move |s: &mut AppState| save_pdf(s, doc_id, true))
                    .build(k)
                    .key("pdf-overwrite"),
            );
        }
        root = root.child(notice).child(hairline(t));
    }

    if let Some(sel) = selected_annot {
        let heading = match sel.author.as_deref().filter(|a| !a.trim().is_empty()) {
            Some(author) => format!("{} · {author}", sel.subtype),
            None => sel.subtype.clone(),
        };
        let note_input = TextInput::new(&s.preview_ui.pdf.annot_edit)
            .label("Annotation comment")
            .placeholder("Add a comment…")
            .on_edit(|s: &mut AppState| &mut s.preview_ui.pdf.annot_edit)
            .on_submit(move |s: &mut AppState, tx| commit_annot_contents(s, doc_id, tx))
            .on_key(move |s: &mut AppState, ev, tx| {
                if ev.key == Key::Escape {
                    if let Some(view) = s.preview_ui.pdf.docs.get_mut(&doc_id) {
                        view.selected_annot = None;
                    }
                    s.preview_ui.pdf.annot_edit.focused = false;
                    tx.focus(scroll_key(doc_id), false);
                    return true;
                }
                false
            });
        let field = FilledInput::new(note_input, &s.preview_ui.pdf.annot_edit).build(k, t);
        let annot_bar = row()
            .key("pdf-annot-bar")
            .w_full()
            .px(8.0)
            .py(4.0)
            .gap(6.0)
            .center_y()
            .fill(t.panel_bg)
            .child(text(heading).font(t.caption).color(t.text_muted))
            .child(el().grow(1.0).min_w(0.0).child(field))
            .child(
                secondary_button("Apply")
                    .control_size(ControlSize::Small)
                    .on_press(move |s: &mut AppState, tx: &mut Tx| {
                        commit_annot_contents(s, doc_id, tx);
                    })
                    .build(k)
                    .key("pdf-annot-apply"),
            )
            .child(
                ToolbarButton::new(&shell_icons::TRASH, "Delete annotation")
                    .muted(true)
                    .on_click_tx(move |s, tx| delete_selected_annot(s, doc_id, tx))
                    .build(k, t)
                    .key("pdf-annot-delete"),
            )
            .child(
                ToolbarButton::new(&glyphs::CLOSE, "Close annotation")
                    .muted(true)
                    .on_click_tx(move |s, tx| {
                        if let Some(view) = s.preview_ui.pdf.docs.get_mut(&doc_id) {
                            view.selected_annot = None;
                        }
                        s.preview_ui.pdf.annot_edit.focused = false;
                        tx.focus(scroll_key(doc_id), false);
                    })
                    .build(k, t)
                    .key("pdf-annot-close"),
            );
        root = root.child(annot_bar).child(hairline(t));
    }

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
            .key("pdf-find-input");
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
    use crate::native::file_preview_read::{
        DEFAULT_PREVIEW_MAX_BYTES, load_file_preview_state, write_authorized_pdf_bytes,
    };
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
        assert!(zoomed_w > fitted[2]);

        click(&mut rt, "pdf-zoom-out");
        assert!(rect(&rt, "pdf-page-0")[2] < zoomed_w);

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
        let render_id = doc_view(&rt).render_id();
        let page1_has_green = rt.state.preview_ui.pdf.tiles.iter().any(|(k, sh)| {
            k.doc == render_id
                && k.page == 1
                && ((sh.px.is_none() && sh.solid.g > 0.9 && sh.solid.r < 0.1)
                    || sh
                        .px
                        .as_ref()
                        .is_some_and(|p| p.rgba().starts_with(&[0, 255, 0, 255])))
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
            .insert((preview.workspace_id.clone(), path.clone()), preview);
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
        assert!((narrow[2] - (420.0 - PAGE_PADDING * 2.0 - 2.0)).abs() < 1.5);
        assert!((narrow[2] / narrow[3] - 1.25).abs() < 0.02);

        rt.update(|s, _| s.shell_ui.preview_maximized = true);
        rt.frame(0.);
        rt.frame(0.05);
        let wide = rect(&rt, "pdf-page-0");
        assert!((wide[2] - (900.0 - PAGE_PADDING * 2.0 - 2.0)).abs() < 1.5);

        click(&mut rt, "pdf-zoom-in");
        assert!(rect(&rt, "pdf-page-0")[2] > wide[2] + 50.0);
        assert_eq!(doc_view(&rt).zoom_mode, PdfZoomMode::Custom);
        assert!((doc_view(&rt).viewport[0] - 900.0).abs() < 1.5);
    }

    #[test]
    fn pdf_supports_find_links_selection_and_idle_poll() {
        let mut rt = runtime(read_pdf(&build_text_and_link_pdf()));
        let doc_id = pdf_handle(&rt).doc_id();

        let renderer = Arc::clone(rt.state.preview_ui.pdf.renderer.as_ref().unwrap());
        assert!(renderer.wait_idle(Duration::from_secs(5)));
        let mut tx = Tx::default();
        poll(&mut rt.state, &mut tx);
        assert!(!poll(&mut rt.state, &mut tx));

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

        let preview = find_pdf_by_id(&rt.state, doc_id).unwrap();
        let target = ensure_view_mut(&mut rt.state, &preview).link_at(0, Point::new(30.0, 45.0));
        assert_eq!(
            target,
            Some(LinkTarget::Uri("https://example.org/docs".into()))
        );

        let tp = preview.doc.text_page(0).unwrap();
        let sel = Selection::start(&tp, 0, Granularity::Line);
        assert_eq!(preview.doc.selection_text(&sel).unwrap(), "Hello Darkline");
        assert!(!tp.range_rects(0..tp.chars.len()).is_empty());
    }

    #[test]
    fn pdf_annotations_rotate_undo_and_durable_save_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("annotated.pdf");
        fs::write(&path, build_text_and_link_pdf()).unwrap();
        let roots = vec![dir.path().to_owned()];
        let preview =
            load_file_preview_state(&roots, "ws", &path, DEFAULT_PREVIEW_MAX_BYTES).unwrap();
        let mut rt = runtime(preview);
        let doc_id = pdf_handle(&rt).doc_id();

        // Select the line and add a highlight.
        rt.update(|s, tx| {
            let preview = find_pdf_by_id(s, doc_id).unwrap();
            let tp = preview.doc.text_page(0).unwrap();
            ensure_view_mut(s, &preview).selection =
                Some(Selection::start(&tp, 0, Granularity::Line));
            apply_text_markup(s, doc_id, TextMarkKind::Highlight, tx);
        });
        assert!(doc_view(&rt).dirty());
        assert!(
            doc_view(&rt)
                .display_doc
                .annots(0)
                .iter()
                .any(|a| a.subtype == "Highlight")
        );

        // Add a note and save its comment text.
        rt.update(|s, tx| {
            add_note_at(s, doc_id, 0, Point::new(40.0, 30.0), tx);
            s.preview_ui.pdf.annot_edit.text = "Review this line".into();
            commit_annot_contents(s, doc_id, tx);
        });
        assert!(
            doc_view(&rt)
                .display_doc
                .annots(0)
                .iter()
                .any(|a| a.note() && a.contents.as_deref() == Some("Review this line"))
        );

        // Rotate swaps 200x100 -> 100x200; undo restores 200x100.
        rt.update(|s, tx| rotate_current_page(s, doc_id, tx));
        assert_eq!(doc_view(&rt).sizes[0], Size::new(100.0, 200.0));
        rt.update(|s, tx| undo_or_redo(s, doc_id, false, tx));
        assert_eq!(doc_view(&rt).sizes[0], Size::new(200.0, 100.0));

        // Serialize via EditDoc and persist with conflict check.
        let (bytes, expected) = {
            let v = doc_view(&rt);
            let mut buf = Vec::new();
            v.edit
                .as_ref()
                .unwrap()
                .save_to(&mut buf, &SaveOptions::default())
                .unwrap();
            (buf, v.file_version.clone())
        };
        let new_ver =
            write_authorized_pdf_bytes(&roots, &path, expected.as_ref(), &bytes, false).unwrap();
        assert_ne!(Some(&new_ver), expected.as_ref());
        // Stale expected version is rejected unless forced.
        assert!(
            write_authorized_pdf_bytes(&roots, &path, expected.as_ref(), &bytes, false).is_err()
        );

        // Reopen from disk via reader-core: both highlight and note are preserved for the agent.
        let reopened = Document::from_bytes(fs::read(&path).unwrap(), None).unwrap();
        let annots = reopened.annots(0);
        assert!(annots.iter().any(|a| a.subtype == "Highlight"));
        assert!(
            annots
                .iter()
                .any(|a| a.note() && a.contents.as_deref() == Some("Review this line"))
        );
    }

    #[test]
    fn closing_pdf_prunes_viewer_state_and_does_not_spawn_workers_when_unused() {
        let mut empty = AppState::default();
        let mut tx = Tx::default();
        assert!(!poll(&mut empty, &mut tx));
        assert!(empty.preview_ui.pdf.renderer.is_none());
        assert!(empty.preview_ui.pdf.gpu.is_none());
        assert!(empty.preview_ui.pdf.ocr.is_none());

        let mut rt = runtime(read_pdf(&build_two_page_pdf()));
        let doc_id = pdf_handle(&rt).doc_id();
        assert!(rt.state.preview_ui.pdf.docs.contains_key(&doc_id));
        rt.state.active_file_preview = None;
        poll(&mut rt.state, &mut tx);
        assert!(!rt.state.preview_ui.pdf.docs.contains_key(&doc_id));
        assert!(rt.state.preview_ui.pdf.tiles.is_empty());
    }

    #[test]
    fn editing_while_save_is_in_flight_keeps_document_dirty() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("in-flight.pdf");
        fs::write(&path, build_text_and_link_pdf()).unwrap();
        let roots = vec![fs::canonicalize(dir.path()).unwrap()];
        let preview =
            load_file_preview_state(&roots, "ws", &path, DEFAULT_PREVIEW_MAX_BYTES).unwrap();
        let path_str = path.to_string_lossy().into_owned();
        let mut rt = runtime(preview);
        rt.state.workspaces.push(crate::state::WorkspaceRecord {
            id: "ws".into(),
            name: "ws".into(),
            path: dir.path().to_string_lossy().into_owned(),
            ..Default::default()
        });
        let doc_id = pdf_handle(&rt).doc_id();

        rt.update(|s, tx| rotate_current_page(s, doc_id, tx));
        assert!(doc_view(&rt).dirty());
        let first_mark = doc_view(&rt).edit.as_ref().unwrap().state_mark();

        let (native_tx, mut native_rx) = tokio::sync::mpsc::unbounded_channel();
        rt.state.services.native_tx = Some(native_tx);
        rt.update(|s, _| save_pdf(s, doc_id, false));
        assert!(doc_view(&rt).saving);

        let cmd = native_rx.try_recv().expect("expected SavePdfPreview");
        let NativeCommand::SavePdfPreview {
            request_id, doc, ..
        } = cmd
        else {
            panic!("unexpected command: {cmd:?}");
        };

        // Make a second edit before the first save completes.
        rt.update(|s, tx| rotate_current_page(s, doc_id, tx));
        let second_mark = doc_view(&rt).edit.as_ref().unwrap().state_mark();
        assert_ne!(first_mark, second_mark);

        let bytes = doc.encode().unwrap();
        let new_ver = write_authorized_pdf_bytes(&roots, &path, None, &bytes, false).unwrap();
        rt.update(|s, _| apply_saved(s, request_id, doc_id, path_str.clone(), Ok(new_ver)));

        assert!(!doc_view(&rt).saving);
        assert_eq!(doc_view(&rt).saved_mark, first_mark);
        assert!(doc_view(&rt).dirty());
    }

    #[test]
    fn sanitize_size_clamps_bounds_and_falls_back_on_invalid() {
        for bad in [
            Size::new(0.0, 100.0),
            Size::new(100.0, -1.0),
            Size::new(f32::NAN, 100.0),
            Size::new(100.0, f32::INFINITY),
            Size::new(f32::NEG_INFINITY, 100.0),
        ] {
            let s = sanitize_size(bad);
            assert_eq!((s.w, s.h), (612.0, 792.0));
        }
        let tiny = sanitize_size(Size::new(0.001, 0.25));
        assert_eq!((tiny.w, tiny.h), (MIN_PAGE_PT, MIN_PAGE_PT));
        let huge = sanitize_size(Size::new(99_999.0, 20_000.0));
        assert_eq!((huge.w, huge.h), (MAX_PAGE_PT, MAX_PAGE_PT));
        let normal = sanitize_size(Size::new(595.0, 842.0));
        assert_eq!((normal.w, normal.h), (595.0, 842.0));
    }

    #[test]
    fn layout_and_tiles_clamp_extreme_zoom_and_coordinates() {
        let sizes = Arc::new(vec![Size::new(1.0, 1.0), Size::new(14_400.0, 14_400.0)]);
        let layout = PdfLayout::compute(
            sizes,
            PdfZoomMode::Custom,
            f32::INFINITY,
            0,
            [f32::INFINITY, f32::NAN],
            4.0,
        );
        assert!(layout.zoom.is_finite());
        assert!(layout.zoom * 4.0 <= MAX_RENDER_SCALE + 0.01);
        assert!(layout.width.is_finite());
        assert!(layout.height.is_finite());

        let mut out = Vec::new();
        let far_page = Rect::from_xywh(0.0, 0.0, 1.0e9, 1.0e9);
        let far_view = Rect::from_xywh(1.0e8, 1.0e8, 512.0, 512.0);
        tiles_in((1, 0), 0, far_page, far_view, 1.0, 1.0, &mut out);
        assert!(out.is_empty());

        let edge_origin = f32::from(u16::MAX) * TILE as f32;
        let edge_view = Rect::from_xywh(edge_origin, edge_origin, 2048.0, 2048.0);
        tiles_in((1, 0), 0, far_page, edge_view, 1.0, 1.0, &mut out);
        assert_eq!(out.len(), 1);
        assert_eq!(
            out[0].kind,
            TileKind::Tile {
                col: u16::MAX,
                row: u16::MAX
            }
        );
    }

    #[test]
    fn apply_saved_preserves_stale_for_distinct_or_unknown_external_change() {
        let make_ver = |tag: &str, size: u64| FileChangeVersion {
            modified_at_ms: size as f64,
            change_time_ms: size as f64,
            size,
            fingerprint: tag.to_string(),
        };
        let mut rt = runtime(read_pdf(&build_text_and_link_pdf()));
        let doc_id = pdf_handle(&rt).doc_id();
        let path = rt.state.active_file_preview.as_ref().unwrap().path.clone();

        let start_save = |rt: &mut Runtime<AppState>, req: &str| {
            let view = rt.state.preview_ui.pdf.docs.get_mut(&doc_id).unwrap();
            view.saving = true;
            view.stale = false;
            view.pending_save_req = Some(req.to_string());
            view.pending_external_version = None;
        };

        let saved = make_ver("v-saved", 100);
        let other = make_ver("v-other", 200);

        start_save(&mut rt, "req-1");
        assert!(handle_external_change(&mut rt.state, &path, Some(&other)));
        apply_saved(
            &mut rt.state,
            "req-1".into(),
            doc_id,
            path.clone(),
            Ok(saved.clone()),
        );
        assert!(doc_view(&rt).stale);

        start_save(&mut rt, "req-2");
        assert!(handle_external_change(&mut rt.state, &path, None));
        apply_saved(
            &mut rt.state,
            "req-2".into(),
            doc_id,
            path.clone(),
            Ok(saved.clone()),
        );
        assert!(doc_view(&rt).stale);

        start_save(&mut rt, "req-3");
        rt.state.preview_ui.pdf.last_saved_version = None;
        assert!(handle_external_change(&mut rt.state, &path, Some(&saved)));
        apply_saved(
            &mut rt.state,
            "req-3".into(),
            doc_id,
            path.clone(),
            Ok(saved.clone()),
        );
        assert!(!doc_view(&rt).stale);

        start_save(&mut rt, "req-4");
        apply_saved(&mut rt.state, "req-4".into(), doc_id, path, Ok(saved));
        assert!(!doc_view(&rt).stale);
    }

    #[test]
    fn latest_worker_reuses_single_thread_and_overwrites_pending_job() {
        struct Job {
            id: usize,
            gate: Option<Arc<(Mutex<bool>, Condvar)>>,
            started: Option<mpsc::Sender<()>>,
            done: mpsc::Sender<(usize, std::thread::ThreadId)>,
        }
        fn run(job: Job) {
            if let Some(started) = job.started {
                let _ = started.send(());
            }
            if let Some(gate) = job.gate {
                let (lock, cv) = &*gate;
                let mut open = lock.lock().unwrap();
                while !*open {
                    open = cv.wait(open).unwrap();
                }
            }
            let _ = job.done.send((job.id, std::thread::current().id()));
        }

        let mut worker = LatestWorker::new("cowork-pdf-test");
        assert!(worker.handle.is_none());
        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        let (started_tx, started_rx) = mpsc::channel();
        let (done_tx, done_rx) = mpsc::channel();

        worker.submit(
            Job {
                id: 1,
                gate: Some(Arc::clone(&gate)),
                started: Some(started_tx),
                done: done_tx.clone(),
            },
            run,
        );
        started_rx.recv_timeout(Duration::from_secs(2)).unwrap();

        for id in [2, 3] {
            worker.submit(
                Job {
                    id,
                    gate: None,
                    started: None,
                    done: done_tx.clone(),
                },
                run,
            );
        }

        *gate.0.lock().unwrap() = true;
        gate.1.notify_all();

        let (id1, tid1) = done_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        let (id_last, tid_last) = done_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(id1, 1);
        assert_eq!(id_last, 3);
        assert_eq!(tid1, tid_last);
    }

    #[test]
    fn latest_worker_drop_detaches_without_blocking_on_in_flight_job() {
        struct Job {
            id: usize,
            gate: Option<Arc<(Mutex<bool>, Condvar)>>,
            started: Option<mpsc::Sender<()>>,
            done: mpsc::Sender<usize>,
        }
        fn run(job: Job) {
            if let Some(tx) = job.started {
                let _ = tx.send(());
            }
            if let Some(gate) = job.gate {
                let (lock, cv) = &*gate;
                let mut open = lock.lock().unwrap();
                while !*open {
                    open = cv.wait(open).unwrap();
                }
            }
            let _ = job.done.send(job.id);
        }

        let mut worker = LatestWorker::new("cowork-pdf-drop-test");
        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        let (started_tx, started_rx) = mpsc::channel();
        let (done_tx, done_rx) = mpsc::channel();

        worker.submit(
            Job {
                id: 1,
                gate: Some(Arc::clone(&gate)),
                started: Some(started_tx),
                done: done_tx.clone(),
            },
            run,
        );
        started_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        worker.submit(
            Job {
                id: 2,
                gate: None,
                started: None,
                done: done_tx,
            },
            run,
        );

        let started_drop = Instant::now();
        drop(worker);
        assert!(started_drop.elapsed() < Duration::from_secs(1));

        *gate.0.lock().unwrap() = true;
        gate.1.notify_all();

        assert_eq!(done_rx.recv_timeout(Duration::from_secs(2)).unwrap(), 1);
        assert_eq!(
            done_rx.recv_timeout(Duration::from_secs(2)),
            Err(mpsc::RecvTimeoutError::Disconnected)
        );
    }

    #[test]
    fn dirty_pdf_defers_navigation_until_discarded() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("dirty.pdf");
        fs::write(&path, build_text_and_link_pdf()).unwrap();
        let roots = vec![dir.path().to_owned()];
        let preview =
            load_file_preview_state(&roots, "ws", &path, DEFAULT_PREVIEW_MAX_BYTES).unwrap();
        let mut rt = runtime(preview);
        let doc_id = pdf_handle(&rt).doc_id();

        assert!(
            !rt.state
                .defer_pdf_navigation(&Action::Shell(ShellAction::CloseFilePreview))
        );

        rt.update(|s, tx| rotate_current_page(s, doc_id, tx));
        assert!(doc_view(&rt).dirty());

        rt.state
            .dispatch(Action::Shell(ShellAction::CloseFilePreview));
        assert!(rt.state.active_file_preview.is_some());
        assert!(doc_view(&rt).pending_leave.is_some());

        discard_pdf_edits_and_leave(&mut rt.state, doc_id);
        assert!(rt.state.active_file_preview.is_none());
    }
}
