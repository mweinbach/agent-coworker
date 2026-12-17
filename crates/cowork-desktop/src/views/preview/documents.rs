//! Inline document previews. Only the native file reader opens the selected file.
//! Page changes reuse its checked bytes, even if the path later changes.
use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, Weak};

use crate::actions::{Action, NativeAction, ShellAction, StoreEvent};
use crate::state::{AppState, FilePreviewState, PreviewImage};
use crate::theme::{ThemeTokens, layout};
use crate::views::base::{ToolbarButton, composer_shadows, hairline};
use crate::views::chat::{attachments, markdown::markdown_style};
use crate::views::shell::icons as shell_icons;
use hayro::hayro_syntax::Pdf;
use hayro::vello_cpu::color::palette::css::WHITE;
use rune::{
    Color, El, Key, MagnifyEvent, Pixels, ScrollPos, SurfaceFit, Tx, col, el, memo, row, text,
};
use rune_kit::{Kit, Markdown};

/// Embedded Word images are resolved on the same worker as the checked ZIP.
#[derive(Clone, Debug)]
pub struct WordImages(
    Arc<std::collections::HashMap<String, rune::Image>>,
    Arc<std::collections::HashMap<String, Vec<String>>>,
);

impl WordImages {
    pub(crate) fn new(
        images: std::collections::HashMap<String, rune::Image>,
        anchors: std::collections::HashMap<String, Vec<String>>,
    ) -> Self {
        Self(Arc::new(images), Arc::new(anchors))
    }
    pub(super) fn for_block(&self, id: &str) -> impl Iterator<Item = &rune::Image> {
        self.1
            .get(id)
            .into_iter()
            .flatten()
            .filter_map(|key| self.0.get(key))
    }
}

impl PartialEq for WordImages {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}
impl Eq for WordImages {}

const PDF_PAGE_PADDING: f32 = 20.0;
const PDF_PAGE_GAP: f32 = 16.0;
const PDF_MIN_ZOOM: f32 = 0.4;
const PDF_MAX_ZOOM: f32 = 3.0;
const PDF_ZOOM_STEPS: &[f32] = &[0.5, 0.75, 1.0, 1.25, 1.5, 2.0, 2.5, 3.0];
const PDF_MAX_CACHED_PAGES: usize = 16;
const PDF_MAX_CACHE_BYTES: usize = 64 * 1024 * 1024;
const PDF_MAX_WORKERS: usize = 2;
const PDF_SCALE_BUCKETS: &[u32] = &[800, 1200, 1600, 2000, 2600];
const PDF_INITIAL_BUCKET: u32 = 1600;
const PDF_DEFAULT_VIEWPORT: (f32, f32) = (640.0, 720.0);
const PDF_SCROLL_KEY: &str = "pdf-scroll";
const PDF_TOOLBAR_HEIGHT: f32 = 36.0;

static NEXT_PDF_DOC_ID: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum PdfZoomMode {
    #[default]
    FitWidth,
    FitPage,
    Custom,
}

#[derive(Clone)]
struct CachedPdfPage {
    page: usize,
    scale_bucket: u32,
    pixels: Pixels,
    byte_len: usize,
    last_used: u64,
}

#[derive(Default)]
struct PdfPageCache {
    entries: Vec<CachedPdfPage>,
    pending: Vec<(usize, u32)>,
    in_flight: HashSet<(usize, u32)>,
    errors: HashMap<usize, String>,
    active_workers: usize,
    tick: u64,
    rev: u64,
}

impl PdfPageCache {
    fn touch(&mut self, page: usize) -> Option<(u32, Pixels)> {
        let next_tick = self.tick.wrapping_add(1);
        if let Some(entry) = self.entries.iter_mut().find(|e| e.page == page) {
            self.tick = next_tick;
            entry.last_used = next_tick;
            return Some((entry.scale_bucket, entry.pixels.clone()));
        }
        None
    }

    fn has_bucket_or_better(&self, page: usize, bucket: u32) -> bool {
        self.entries
            .iter()
            .any(|e| e.page == page && e.scale_bucket >= bucket)
    }

    fn insert(&mut self, page: usize, scale_bucket: u32, pixels: Pixels, byte_len: usize) {
        self.tick = self.tick.wrapping_add(1);
        let tick = self.tick;
        if let Some(existing) = self.entries.iter_mut().find(|e| e.page == page) {
            if existing.scale_bucket > scale_bucket {
                return;
            }
            existing.scale_bucket = scale_bucket;
            existing.pixels = pixels;
            existing.byte_len = byte_len;
            existing.last_used = tick;
        } else {
            self.entries.push(CachedPdfPage {
                page,
                scale_bucket,
                pixels,
                byte_len,
                last_used: tick,
            });
        }
        self.errors.remove(&page);
        self.evict();
        self.rev = self.rev.wrapping_add(1);
    }

    fn evict(&mut self) {
        let mut total_bytes: usize = self.entries.iter().map(|e| e.byte_len).sum();
        while self.entries.len() > PDF_MAX_CACHED_PAGES
            || (total_bytes > PDF_MAX_CACHE_BYTES && self.entries.len() > 1)
        {
            let Some((oldest_idx, _)) = self
                .entries
                .iter()
                .enumerate()
                .min_by_key(|(_, e)| e.last_used)
            else {
                break;
            };
            let removed = self.entries.swap_remove(oldest_idx);
            total_bytes = total_bytes.saturating_sub(removed.byte_len);
        }
    }
}

/// Shared render context passed to scroll/layout observers without holding `&mut AppState`.
#[derive(Clone)]
struct PdfRenderHandle {
    doc_id: u64,
    data: Arc<Vec<u8>>,
    page_dims: Arc<Vec<(f32, f32)>>,
    cache: Arc<Mutex<PdfPageCache>>,
    scroll_y_bits: Arc<AtomicU32>,
    last_reported_page: Arc<AtomicUsize>,
    event_tx: tokio::sync::mpsc::UnboundedSender<StoreEvent>,
    wake: Option<Arc<dyn Fn() + Send + Sync>>,
}

impl PdfRenderHandle {
    fn enqueue_pages(
        &self,
        target_pages: impl IntoIterator<Item = (usize, u32)>,
        focus_page: usize,
    ) {
        let mut spawn_count = 0;
        {
            let Ok(mut cache) = self.cache.lock() else {
                return;
            };
            for (page, bucket) in target_pages {
                if page >= self.page_dims.len() {
                    continue;
                }
                if cache.has_bucket_or_better(page, bucket) {
                    continue;
                }
                if cache
                    .in_flight
                    .iter()
                    .any(|&(p, b)| p == page && b >= bucket)
                {
                    continue;
                }
                // Upgrade queued bucket if the same page is already waiting at a lower resolution.
                if let Some(pos) = cache.pending.iter().position(|&(p, _)| p == page) {
                    if cache.pending[pos].1 < bucket {
                        cache.pending[pos].1 = bucket;
                    }
                    continue;
                }
                cache.pending.push((page, bucket));
            }
            // Keep the queue sorted so the page closest to what the user is viewing renders next.
            cache.pending.sort_by_key(|&(p, _)| p.abs_diff(focus_page));
            while cache.active_workers < PDF_MAX_WORKERS && !cache.pending.is_empty() {
                cache.active_workers += 1;
                spawn_count += 1;
            }
        }
        for _ in 0..spawn_count {
            let doc_id = self.doc_id;
            let data = Arc::clone(&self.data);
            let cache_weak: Weak<Mutex<PdfPageCache>> = Arc::downgrade(&self.cache);
            let tx = self.event_tx.clone();
            let wake = self.wake.clone();
            let spawned = std::thread::Builder::new()
                .name("cowork-pdf-page".into())
                .spawn(move || {
                    loop {
                        let next_job = {
                            let Some(cache_arc) = cache_weak.upgrade() else {
                                break;
                            };
                            let Ok(mut cache) = cache_arc.lock() else {
                                break;
                            };
                            let Some(job) = cache.pending.first().copied() else {
                                cache.active_workers = cache.active_workers.saturating_sub(1);
                                break;
                            };
                            cache.pending.remove(0);
                            cache.in_flight.insert(job);
                            job
                        };
                        let (page, bucket) = next_job;
                        let data_for_render = Arc::clone(&data);
                        let result = std::panic::catch_unwind(move || {
                            render_pdf_page(&data_for_render, page, bucket)
                        })
                        .unwrap_or_else(|_| Err("This page could not be drawn.".into()));
                        if let Some(cache_arc) = cache_weak.upgrade()
                            && let Ok(mut cache) = cache_arc.lock()
                        {
                            cache.in_flight.remove(&next_job);
                        }
                        if tx
                            .send(StoreEvent::PdfPageRendered {
                                doc_id,
                                page,
                                scale_bucket: bucket,
                                result,
                            })
                            .is_err()
                        {
                            if let Some(cache_arc) = cache_weak.upgrade()
                                && let Ok(mut cache) = cache_arc.lock()
                            {
                                cache.active_workers = cache.active_workers.saturating_sub(1);
                            }
                            break;
                        }
                        if let Some(wake) = wake.as_ref() {
                            wake();
                        }
                    }
                });
            if spawned.is_err()
                && let Ok(mut cache) = self.cache.lock()
            {
                cache.active_workers = cache.active_workers.saturating_sub(1);
            }
        }
    }
}

/// The PDF stays in memory only while the preview is open; pages render lazily into a bounded LRU cache.
#[derive(Clone)]
pub struct PdfPreview {
    doc_id: u64,
    data: Arc<Vec<u8>>,
    page_dims: Arc<Vec<(f32, f32)>>,
    current_page: usize,
    zoom_mode: PdfZoomMode,
    /// Relative to fit-width when `zoom_mode == PdfZoomMode::Custom`.
    zoom: f32,
    viewport: (f32, f32),
    cache: Arc<Mutex<PdfPageCache>>,
    cache_rev: u64,
    scroll_y_bits: Arc<AtomicU32>,
    last_reported_page: Arc<AtomicUsize>,
}

impl std::fmt::Debug for PdfPreview {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PdfPreview")
            .field("doc_id", &self.doc_id)
            .field("page", &self.current_page)
            .field("count", &self.page_dims.len())
            .field("zoom_mode", &self.zoom_mode)
            .field("zoom", &self.zoom)
            .field("viewport", &self.viewport)
            .field("cache_rev", &self.cache_rev)
            .finish_non_exhaustive()
    }
}

impl PartialEq for PdfPreview {
    fn eq(&self, other: &Self) -> bool {
        self.doc_id == other.doc_id
            && self.current_page == other.current_page
            && self.zoom_mode == other.zoom_mode
            && self.zoom.to_bits() == other.zoom.to_bits()
            && self.viewport.0.to_bits() == other.viewport.0.to_bits()
            && self.viewport.1.to_bits() == other.viewport.1.to_bits()
            && self.cache_rev == other.cache_rev
    }
}
impl Eq for PdfPreview {}

fn quantize_scale_bucket(target_long_side: f32) -> u32 {
    let clamped = target_long_side.clamp(400.0, 2600.0);
    for &bucket in PDF_SCALE_BUCKETS {
        if (bucket as f32) >= clamped {
            return bucket;
        }
    }
    *PDF_SCALE_BUCKETS.last().unwrap_or(&PDF_INITIAL_BUCKET)
}

fn render_pdf_page(
    data: &Arc<Vec<u8>>,
    page: usize,
    max_long_side: u32,
) -> Result<(u32, u32, Vec<u8>), String> {
    let pdf =
        Pdf::new(Arc::clone(data)).map_err(|_| "The file is invalid or password protected.")?;
    let selected = pdf.pages().get(page).ok_or("The page is unavailable.")?;
    let (width, height) = selected.render_dimensions();
    if !width.is_finite() || !height.is_finite() || width <= 0. || height <= 0. {
        return Err("The page size is invalid.".into());
    }
    let scale = ((max_long_side as f32) / width.max(height)).min(4.0);
    if width.min(height) * scale < 1. {
        return Err("The page is too narrow to render.".into());
    }
    let raster = hayro::render(
        selected,
        &hayro::RenderCache::new(),
        &Default::default(),
        &Default::default(),
        &hayro::PixmapSettings {
            x_scale: scale,
            y_scale: scale,
            bg_color: WHITE,
        },
    );
    Ok((
        raster.width().into(),
        raster.height().into(),
        raster.data_as_u8_slice().to_vec(),
    ))
}

impl PdfPreview {
    pub(crate) fn new(bytes: Vec<u8>) -> Result<Self, String> {
        let data = Arc::new(bytes);
        let doc_data = Arc::clone(&data);
        let page_dims = std::panic::catch_unwind(move || -> Result<Vec<(f32, f32)>, String> {
            let pdf =
                Pdf::new(doc_data).map_err(|_| "The file is invalid or password protected.")?;
            let pages = pdf.pages();
            if pages.is_empty() {
                return Err("The document has no pages.".into());
            }
            let mut dims = Vec::with_capacity(pages.len());
            for i in 0..pages.len() {
                let p = pages.get(i).ok_or("The page is unavailable.")?;
                let (w, h) = p.render_dimensions();
                if !w.is_finite() || !h.is_finite() || w <= 0. || h <= 0. {
                    dims.push((612.0, 792.0));
                } else {
                    dims.push((w, h));
                }
            }
            Ok(dims)
        })
        .unwrap_or_else(|_| Err("This document could not be opened.".into()))?;

        let first_data = Arc::clone(&data);
        let (w, h, rgba) =
            std::panic::catch_unwind(move || render_pdf_page(&first_data, 0, PDF_INITIAL_BUCKET))
                .unwrap_or_else(|_| Err("This page could not be drawn.".into()))?;
        let byte_len = rgba.len();
        let pixels = Pixels::from_rgba(w, h, rgba);
        let mut cache = PdfPageCache::default();
        cache.insert(0, PDF_INITIAL_BUCKET, pixels, byte_len);
        let cache_rev = cache.rev;

        Ok(Self {
            doc_id: NEXT_PDF_DOC_ID.fetch_add(1, Ordering::Relaxed),
            data,
            page_dims: Arc::new(page_dims),
            current_page: 0,
            zoom_mode: PdfZoomMode::FitWidth,
            zoom: 1.0,
            viewport: PDF_DEFAULT_VIEWPORT,
            cache: Arc::new(Mutex::new(cache)),
            cache_rev,
            scroll_y_bits: Arc::new(AtomicU32::new(0.0_f32.to_bits())),
            last_reported_page: Arc::new(AtomicUsize::new(0)),
        })
    }

    pub(crate) fn page_count(&self) -> usize {
        self.page_dims.len()
    }

    fn displayed_page_size(
        page_dims: &[(f32, f32)],
        page: usize,
        viewport: (f32, f32),
        zoom_mode: PdfZoomMode,
        zoom: f32,
    ) -> (f32, f32) {
        let (nat_w, nat_h) = page_dims.get(page).copied().unwrap_or((612.0, 792.0));
        // Reserve 2 pt for the sheet's left/right hairline border so Fit Width never overflows.
        let avail_w = (viewport.0 - PDF_PAGE_PADDING * 2.0 - 2.0).max(160.0);
        let avail_h = (viewport.1 - PDF_PAGE_PADDING * 2.0 - 2.0).max(160.0);
        let fit_w_scale = avail_w / nat_w;
        let scale = match zoom_mode {
            PdfZoomMode::FitWidth => fit_w_scale,
            PdfZoomMode::FitPage => fit_w_scale.min(avail_h / nat_h),
            PdfZoomMode::Custom => fit_w_scale * zoom.clamp(PDF_MIN_ZOOM, PDF_MAX_ZOOM),
        };
        ((nat_w * scale).max(1.0), (nat_h * scale).max(1.0))
    }

    fn effective_zoom(&self) -> f32 {
        match self.zoom_mode {
            PdfZoomMode::FitWidth => 1.0,
            PdfZoomMode::FitPage => {
                let (nat_w, nat_h) = self
                    .page_dims
                    .get(self.current_page)
                    .copied()
                    .unwrap_or((612.0, 792.0));
                let avail_w = (self.viewport.0 - PDF_PAGE_PADDING * 2.0 - 2.0).max(160.0);
                let avail_h = (self.viewport.1 - PDF_PAGE_PADDING * 2.0 - 2.0).max(160.0);
                let fit_w = avail_w / nat_w;
                let fit_p = fit_w.min(avail_h / nat_h);
                (fit_p / fit_w).clamp(PDF_MIN_ZOOM, PDF_MAX_ZOOM)
            }
            PdfZoomMode::Custom => self.zoom.clamp(PDF_MIN_ZOOM, PDF_MAX_ZOOM),
        }
    }

    fn zoom_label(&self) -> String {
        match self.zoom_mode {
            PdfZoomMode::FitWidth => "Fit".into(),
            PdfZoomMode::FitPage => "Page".into(),
            PdfZoomMode::Custom => format!("{}%", (self.zoom * 100.0).round() as i32),
        }
    }

    fn page_top_y(
        page_dims: &[(f32, f32)],
        target_page: usize,
        viewport: (f32, f32),
        zoom_mode: PdfZoomMode,
        zoom: f32,
    ) -> f32 {
        let mut y = PDF_PAGE_PADDING;
        for idx in 0..target_page.min(page_dims.len()) {
            let (_, h) = Self::displayed_page_size(page_dims, idx, viewport, zoom_mode, zoom);
            y += h + PDF_PAGE_GAP;
        }
        y
    }

    fn page_at_scroll_y(
        page_dims: &[(f32, f32)],
        scroll_y: f32,
        viewport: (f32, f32),
        zoom_mode: PdfZoomMode,
        zoom: f32,
    ) -> usize {
        if page_dims.is_empty() {
            return 0;
        }
        let focus_y = scroll_y.max(0.0) + viewport.1 * 0.4;
        let mut y = PDF_PAGE_PADDING;
        for idx in 0..page_dims.len() {
            let (_, h) = Self::displayed_page_size(page_dims, idx, viewport, zoom_mode, zoom);
            let bottom = y + h + PDF_PAGE_GAP * 0.5;
            if focus_y <= bottom {
                return idx;
            }
            y += h + PDF_PAGE_GAP;
        }
        page_dims.len() - 1
    }

    fn visible_page_range(
        page_dims: &[(f32, f32)],
        scroll_y: f32,
        viewport: (f32, f32),
        zoom_mode: PdfZoomMode,
        zoom: f32,
    ) -> std::ops::RangeInclusive<usize> {
        if page_dims.is_empty() {
            return 0..=0;
        }
        let top = scroll_y.max(0.0);
        let bottom = top + viewport.1.max(200.0);
        let mut y = PDF_PAGE_PADDING;
        let mut first = None;
        let mut last = 0;
        for idx in 0..page_dims.len() {
            let (_, h) = Self::displayed_page_size(page_dims, idx, viewport, zoom_mode, zoom);
            let page_bottom = y + h;
            if page_bottom >= top && y <= bottom {
                if first.is_none() {
                    first = Some(idx);
                }
                last = idx;
            }
            y += h + PDF_PAGE_GAP;
        }
        let start = first.unwrap_or(0).saturating_sub(1);
        let end = (last + 1).min(page_dims.len() - 1);
        start..=end
    }

    fn bucket_for_page(
        page_dims: &[(f32, f32)],
        page: usize,
        viewport: (f32, f32),
        zoom_mode: PdfZoomMode,
        zoom: f32,
    ) -> u32 {
        let (w, h) = Self::displayed_page_size(page_dims, page, viewport, zoom_mode, zoom);
        quantize_scale_bucket(w.max(h) * 2.0)
    }

    fn render_handle(&self, s: &AppState) -> PdfRenderHandle {
        PdfRenderHandle {
            doc_id: self.doc_id,
            data: Arc::clone(&self.data),
            page_dims: Arc::clone(&self.page_dims),
            cache: Arc::clone(&self.cache),
            scroll_y_bits: Arc::clone(&self.scroll_y_bits),
            last_reported_page: Arc::clone(&self.last_reported_page),
            event_tx: s.services.event_tx.clone(),
            wake: s.services.poll_waker.clone(),
        }
    }

    fn cached_page_pixels(&self, page: usize) -> Option<Pixels> {
        self.cache.lock().ok()?.touch(page).map(|(_, p)| p)
    }

    fn cached_page_error(&self, page: usize) -> Option<String> {
        self.cache.lock().ok()?.errors.get(&page).cloned()
    }

    fn queue_visible_pages(&self, handle: &PdfRenderHandle, scroll_y: f32) {
        let range = Self::visible_page_range(
            &self.page_dims,
            scroll_y,
            self.viewport,
            self.zoom_mode,
            self.zoom,
        );
        let focus = Self::page_at_scroll_y(
            &self.page_dims,
            scroll_y,
            self.viewport,
            self.zoom_mode,
            self.zoom,
        );
        let jobs: Vec<(usize, u32)> = range
            .map(|p| {
                (
                    p,
                    Self::bucket_for_page(
                        &self.page_dims,
                        p,
                        self.viewport,
                        self.zoom_mode,
                        self.zoom,
                    ),
                )
            })
            .collect();
        handle.enqueue_pages(jobs, focus);
    }

    pub(crate) fn apply_rendered_page(
        &mut self,
        doc_id: u64,
        page: usize,
        scale_bucket: u32,
        result: Result<(u32, u32, Vec<u8>), String>,
    ) -> bool {
        if self.doc_id != doc_id {
            return false;
        }
        let Ok(mut cache) = self.cache.lock() else {
            return false;
        };
        match result {
            Ok((w, h, rgba)) => {
                let byte_len = rgba.len();
                let pixels = Pixels::from_rgba(w, h, rgba);
                cache.insert(page, scale_bucket, pixels, byte_len);
            }
            Err(err) => {
                cache.errors.insert(page, err);
                cache.rev = cache.rev.wrapping_add(1);
            }
        }
        self.cache_rev = cache.rev;
        true
    }

    pub(crate) fn apply_scrolled_page(&mut self, doc_id: u64, page: usize) -> bool {
        if self.doc_id != doc_id || page >= self.page_dims.len() || self.current_page == page {
            return false;
        }
        self.current_page = page;
        self.last_reported_page.store(page, Ordering::Relaxed);
        true
    }
}

fn active_pdf_mut(s: &mut AppState) -> Option<&mut PdfPreview> {
    match s
        .active_file_preview
        .as_mut()
        .and_then(|p| p.image.as_mut())
    {
        Some(PreviewImage::Pdf(pdf)) => Some(pdf),
        _ => None,
    }
}

pub(crate) fn sync_active_pdf_to_tab(s: &mut AppState) {
    let Some(preview) = s.active_file_preview.as_ref() else {
        return;
    };
    if matches!(preview.image, Some(PreviewImage::Pdf(_)))
        && let Some(slot) = s.shell_ui.open_file_previews.get_mut(&preview.path)
    {
        *slot = preview.clone();
    }
}

fn jump_to_page(s: &mut AppState, target: usize, tx: &mut Tx) {
    let Some(handle) = active_pdf_mut(s).map(|pdf| (pdf.clone(), pdf.current_page)) else {
        return;
    };
    let (snapshot, _) = handle;
    let clamped = target.min(snapshot.page_count().saturating_sub(1));
    let target_y = (PdfPreview::page_top_y(
        &snapshot.page_dims,
        clamped,
        snapshot.viewport,
        snapshot.zoom_mode,
        snapshot.zoom,
    ) - PDF_PAGE_PADDING)
        .max(0.0);
    let render_handle = snapshot.render_handle(s);
    if let Some(pdf) = active_pdf_mut(s) {
        pdf.current_page = clamped;
        pdf.last_reported_page.store(clamped, Ordering::Relaxed);
        pdf.scroll_y_bits
            .store(target_y.to_bits(), Ordering::Relaxed);
        pdf.queue_visible_pages(&render_handle, target_y);
    }
    sync_active_pdf_to_tab(s);
    tx.scroll_to_y(PDF_SCROLL_KEY, target_y);
}

fn apply_zoom_change(s: &mut AppState, next_mode: PdfZoomMode, next_zoom: f32, tx: &mut Tx) {
    let render_handle = {
        let Some(pdf) = active_pdf_mut(s) else {
            return;
        };
        pdf.clone()
    }
    .render_handle(s);

    let scroll_y_after = {
        let Some(pdf) = active_pdf_mut(s) else {
            return;
        };
        let old_scroll = f32::from_bits(pdf.scroll_y_bits.load(Ordering::Relaxed));
        let anchor_page = PdfPreview::page_at_scroll_y(
            &pdf.page_dims,
            old_scroll,
            pdf.viewport,
            pdf.zoom_mode,
            pdf.zoom,
        );
        let old_top = PdfPreview::page_top_y(
            &pdf.page_dims,
            anchor_page,
            pdf.viewport,
            pdf.zoom_mode,
            pdf.zoom,
        );
        let (_, old_h) = PdfPreview::displayed_page_size(
            &pdf.page_dims,
            anchor_page,
            pdf.viewport,
            pdf.zoom_mode,
            pdf.zoom,
        );
        let frac = ((old_scroll - (old_top - PDF_PAGE_PADDING)) / old_h.max(1.0)).clamp(0.0, 1.0);

        pdf.zoom_mode = next_mode;
        pdf.zoom = next_zoom.clamp(PDF_MIN_ZOOM, PDF_MAX_ZOOM);

        let new_top = PdfPreview::page_top_y(
            &pdf.page_dims,
            anchor_page,
            pdf.viewport,
            pdf.zoom_mode,
            pdf.zoom,
        );
        let (_, new_h) = PdfPreview::displayed_page_size(
            &pdf.page_dims,
            anchor_page,
            pdf.viewport,
            pdf.zoom_mode,
            pdf.zoom,
        );
        let new_y = ((new_top - PDF_PAGE_PADDING) + frac * new_h).max(0.0);
        pdf.scroll_y_bits.store(new_y.to_bits(), Ordering::Relaxed);
        pdf.current_page = anchor_page;
        pdf.last_reported_page.store(anchor_page, Ordering::Relaxed);
        pdf.queue_visible_pages(&render_handle, new_y);
        new_y
    };
    sync_active_pdf_to_tab(s);
    tx.scroll_to_instant(PDF_SCROLL_KEY, 0.0, scroll_y_after);
}

fn step_zoom(s: &mut AppState, dir: i32, tx: &mut Tx) {
    let Some(cur) = active_pdf_mut(s).map(|p| p.effective_zoom()) else {
        return;
    };
    let next = if dir > 0 {
        PDF_ZOOM_STEPS
            .iter()
            .copied()
            .find(|&z| z > cur + 0.01)
            .unwrap_or(PDF_MAX_ZOOM)
    } else {
        PDF_ZOOM_STEPS
            .iter()
            .rev()
            .copied()
            .find(|&z| z < cur - 0.01)
            .unwrap_or(PDF_MIN_ZOOM)
    };
    apply_zoom_change(s, PdfZoomMode::Custom, next, tx);
}

fn toggle_fit_mode(s: &mut AppState, tx: &mut Tx) {
    let Some(mode) = active_pdf_mut(s).map(|p| p.zoom_mode) else {
        return;
    };
    let next = match mode {
        PdfZoomMode::FitWidth => PdfZoomMode::FitPage,
        PdfZoomMode::FitPage | PdfZoomMode::Custom => PdfZoomMode::FitWidth,
    };
    apply_zoom_change(s, next, 1.0, tx);
}

fn handle_pdf_magnify(s: &mut AppState, ev: MagnifyEvent, tx: &mut Tx) -> bool {
    let Some(cur) = active_pdf_mut(s).map(|p| p.effective_zoom()) else {
        return false;
    };
    if !ev.delta.is_finite() || ev.delta.abs() < f32::EPSILON {
        return true;
    }
    let factor = (1.0 + ev.delta).clamp(0.5, 2.0);
    let next = (cur * factor).clamp(PDF_MIN_ZOOM, PDF_MAX_ZOOM);
    if (next - cur).abs() > 0.005 {
        apply_zoom_change(s, PdfZoomMode::Custom, next, tx);
    }
    true
}

pub(crate) fn pdf_view(s: &AppState, pdf: &PdfPreview, k: &Kit, t: &ThemeTokens) -> El {
    let count = pdf.page_count();
    let current = pdf.current_page.min(count.saturating_sub(1));
    let eff_zoom = pdf.effective_zoom();
    let handle = pdf.render_handle(s);
    let zoom_label = pdf.zoom_label();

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
            .on_press(move |s: &mut AppState, tx: &mut Tx| toggle_fit_mode(s, tx))
            .child(text(zoom_label).font(t.label).color(t.text_base)),
        t.hover,
        t.pressed,
    );

    let toolbar = row()
        .key("pdf-toolbar")
        .w_full()
        .h(PDF_TOOLBAR_HEIGHT)
        .px(8.0)
        .gap(2.0)
        .center_y()
        .fill(t.panel_bg)
        .child(
            ToolbarButton::new(&shell_icons::ARROW_LEFT, "Previous page")
                .muted(true)
                .disabled(current == 0)
                .on_click_tx(move |s, tx| jump_to_page(s, current.saturating_sub(1), tx))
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
                .on_click_tx(move |s, tx| jump_to_page(s, current + 1, tx))
                .build(k, t)
                .key("pdf-next"),
        )
        .child(el().grow(1.0))
        .child(
            ToolbarButton::new(&shell_icons::ZOOM_OUT, "Zoom out")
                .muted(true)
                .shortcut("cmd+-")
                .disabled(eff_zoom <= PDF_MIN_ZOOM + 0.01)
                .on_click_tx(|s, tx| step_zoom(s, -1, tx))
                .build(k, t)
                .key("pdf-zoom-out"),
        )
        .child(zoom_reset_btn)
        .child(
            ToolbarButton::new(&shell_icons::ZOOM_IN, "Zoom in")
                .muted(true)
                .shortcut("cmd+=")
                .disabled(eff_zoom >= PDF_MAX_ZOOM - 0.01)
                .on_click_tx(|s, tx| step_zoom(s, 1, tx))
                .build(k, t)
                .key("pdf-zoom-in"),
        );

    let shadows = composer_shadows(t);
    let max_page_w = (0..count)
        .map(|i| {
            PdfPreview::displayed_page_size(
                &pdf.page_dims,
                i,
                pdf.viewport,
                pdf.zoom_mode,
                pdf.zoom,
            )
            .0
        })
        .fold(0.0_f32, f32::max);
    let content_w = max_page_w + PDF_PAGE_PADDING * 2.0;
    let stack = col()
        .key(format!("pdf-pages-{}", pdf.doc_id))
        .items_center()
        .px(PDF_PAGE_PADDING)
        .py(PDF_PAGE_PADDING)
        .gap(PDF_PAGE_GAP)
        .transition(rune::Transition::none())
        .instant_changes();
    let mut stack = if content_w > pdf.viewport.0 {
        stack.w(content_w)
    } else {
        stack.w_full()
    };

    for page_idx in 0..count {
        let (pw, ph) = PdfPreview::displayed_page_size(
            &pdf.page_dims,
            page_idx,
            pdf.viewport,
            pdf.zoom_mode,
            pdf.zoom,
        );
        let page_key = if page_idx == current {
            "pdf-page".to_string()
        } else {
            format!("pdf-page-{page_idx}")
        };
        let mut sheet = el()
            .key(page_key)
            .w(pw)
            .h(ph)
            .fill(Color::WHITE)
            .border(1.0, t.border_muted)
            .clip_rounded(2.0)
            .radius(2.0)
            .transition(rune::Transition::none())
            .role("image")
            .label(format!("PDF page {} of {count}", page_idx + 1));
        for sh in shadows {
            sheet = sheet.shadow(sh.y, sh.blur, sh.color);
        }
        if let Some(pixels) = pdf.cached_page_pixels(page_idx) {
            sheet = sheet.pixels_fit(&pixels, SurfaceFit::Fit);
        } else if let Some(err) = pdf.cached_page_error(page_idx) {
            sheet = sheet
                .center()
                .padding(16.0)
                .child(text(err).font(t.caption).color(t.danger).wrap().center());
        } else {
            sheet = sheet.center().child(
                text(format!("Page {}", page_idx + 1))
                    .font(t.caption)
                    .color(Color::BLACK.alpha(0.35)),
            );
        }
        stack = stack.child(sheet);
    }

    let handle_layout = handle.clone();
    let handle_scroll = handle;
    let zoom_mode = pdf.zoom_mode;
    let zoom = pdf.zoom;
    let viewport_for_scroll = pdf.viewport;

    let canvas_bg = if t.dark { t.app_bg } else { t.sidebar_bg };
    let scroller = col()
        .key(PDF_SCROLL_KEY)
        .w_full()
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .fill(canvas_bg)
        .focusable(true)
        .scroll_xy()
        .on_layout_tx(move |s: &mut AppState, rect, tx| {
            let (w, h) = (rect[2], rect[3]);
            if w <= 1.0 || h <= 1.0 {
                tx.live_only();
                return;
            }
            let scroll_y = {
                let Some(pdf) = active_pdf_mut(s) else {
                    tx.live_only();
                    return;
                };
                let changed = (pdf.viewport.0 - w).abs() > 0.5 || (pdf.viewport.1 - h).abs() > 0.5;
                pdf.viewport = (w, h);
                let y = f32::from_bits(pdf.scroll_y_bits.load(Ordering::Relaxed));
                pdf.queue_visible_pages(&handle_layout, y);
                if !changed {
                    tx.live_only();
                    return;
                }
                y
            };
            sync_active_pdf_to_tab(s);
            let _ = scroll_y;
        })
        .on_scroll_offset(move |pos: ScrollPos| {
            let y = pos.offset[1].max(0.0);
            handle_scroll
                .scroll_y_bits
                .store(y.to_bits(), Ordering::Relaxed);
            let vp = if pos.viewport[0] > 1.0 && pos.viewport[1] > 1.0 {
                (pos.viewport[0], pos.viewport[1])
            } else {
                viewport_for_scroll
            };
            let page =
                PdfPreview::page_at_scroll_y(&handle_scroll.page_dims, y, vp, zoom_mode, zoom);
            let prev = handle_scroll
                .last_reported_page
                .swap(page, Ordering::Relaxed);
            let range =
                PdfPreview::visible_page_range(&handle_scroll.page_dims, y, vp, zoom_mode, zoom);
            let jobs: Vec<(usize, u32)> = range
                .map(|p| {
                    (
                        p,
                        PdfPreview::bucket_for_page(
                            &handle_scroll.page_dims,
                            p,
                            vp,
                            zoom_mode,
                            zoom,
                        ),
                    )
                })
                .collect();
            handle_scroll.enqueue_pages(jobs, page);
            if prev != page {
                let _ = handle_scroll.event_tx.send(StoreEvent::PdfPageScrolled {
                    doc_id: handle_scroll.doc_id,
                    page,
                });
                if let Some(wake) = handle_scroll.wake.as_ref() {
                    wake();
                }
            }
        })
        .on_magnify(handle_pdf_magnify)
        .on_key(move |s: &mut AppState, e, tx| {
            if e.is_command('=') || e.is_command('+') {
                step_zoom(s, 1, tx);
                return true;
            }
            if e.is_command('-') {
                step_zoom(s, -1, tx);
                return true;
            }
            if e.is_command('0') {
                apply_zoom_change(s, PdfZoomMode::FitWidth, 1.0, tx);
                return true;
            }
            match e.key {
                Key::Left | Key::PageUp => {
                    jump_to_page(s, current.saturating_sub(1), tx);
                    true
                }
                Key::Right | Key::PageDown => {
                    jump_to_page(s, current + 1, tx);
                    true
                }
                Key::Home => {
                    jump_to_page(s, 0, tx);
                    true
                }
                Key::End => {
                    jump_to_page(s, count.saturating_sub(1), tx);
                    true
                }
                _ => false,
            }
        })
        .child(stack);

    col()
        .key("pdf-preview")
        .w_full()
        .h_full()
        .min_h(0.0)
        .min_w(0.0)
        .child(toolbar)
        .child(hairline(t))
        .child(k.scroll_bar(scroller).w_full().grow(1.0).min_h(0.0))
}

/// Use Rune's language table and cached, size-limited lexers in both the
/// read-only preview and Canvas editor. Preserve source text byte for byte.
pub(crate) fn source_spans(path: &str, source: &str, k: &Kit) -> Option<Vec<rune::Span>> {
    use rune_kit::syntax::{Highlighter, SyntaxTheme, lang_for_path};
    let lang = lang_for_path(path).or_else(|| lang_for_path(&path.to_ascii_lowercase()))?;
    let highlights = Highlighter::builtin().highlight(Some(lang), source);
    Some(SyntaxTheme::from_kit(k).spans(&highlights, 0))
}

pub(crate) fn source_view(path: &str, source: &str, k: &Kit, t: &ThemeTokens) -> Option<El> {
    use std::fmt::Write as _;
    const MAX_LINES: usize = 10_000;
    let end = source
        .match_indices('\n')
        .nth(MAX_LINES - 1)
        .map_or(source.len(), |(i, _)| i);
    let code = &source[..end];
    let spans = source_spans(path, code, k)?;
    let count = code.bytes().filter(|&b| b == b'\n').count() + 1;
    let width = count.to_string().len();
    let mut numbers = String::with_capacity((width + 1) * count);
    for line in 1..=count {
        if line > 1 {
            numbers.push('\n');
        }
        let _ = write!(numbers, "{line:width$}");
    }
    let mut pane = col().key("file-preview-code").w_full().min_w(0.);
    if end + 1 < source.len() {
        pane = pane.child(
            text("Showing the first 10,000 lines. Open the full file in the default app.")
                .font(t.caption)
                .color(t.warning)
                .wrap(),
        );
    }
    Some(
        pane.child(
            row()
                .w_full()
                .min_w(0.)
                .items_start()
                .gap(14.)
                .child(
                    text(numbers)
                        .key("file-preview-lines")
                        .font(t.code)
                        .color(t.text_faint)
                        .a11y_hidden(),
                )
                .child(
                    col().grow(1.).min_w(0.).scroll_x().child(
                        rune::rich(code.to_string(), spans)
                            .font(t.code)
                            .color(t.text_base)
                            .selectable(true),
                    ),
                ),
        ),
    )
}

// Resolve Markdown references relative to the document, then let the shared
// workspace resolver check the target (including symlinks) before opening it.
fn document_reference<'a>(origin: Option<&url::Url>, href: &'a str) -> std::borrow::Cow<'a, str> {
    if !href.starts_with("data:")
        && !href.starts_with('#')
        && let Some(target) = origin.and_then(|doc| doc.join(href).ok())
        && target.scheme() == "file"
    {
        return std::borrow::Cow::Owned(target.into());
    }
    std::borrow::Cow::Borrowed(href)
}

pub(crate) fn text_view(
    s: &AppState,
    preview: &FilePreviewState,
    content: &str,
    k: &Kit,
    t: &ThemeTokens,
) -> El {
    // Keep parsing and syntax highlighting bounded even for a large log or a
    // one-line production bundle. The default app always gets the full file.
    const MAX_BYTES: usize = 512 * 1024;
    let end = content.floor_char_boundary(content.len().min(MAX_BYTES));
    let src = &content[..end];
    let workspace = s
        .workspaces
        .iter()
        .find(|w| w.id == preview.workspace_id)
        .map(|w| w.path.as_str());
    let mut hash = DefaultHasher::new();
    (
        src,
        workspace,
        content.len(),
        &preview.path,
        &preview.workspace_id,
        preview.is_markdown,
        t.dark,
        s.ui_scale.to_bits(),
        s.desktop_settings.accent_palette,
        s.effective_high_contrast(),
        s.route().active_thread_id.is_some(),
    )
        .hash(&mut hash);
    let word = match &preview.image {
        Some(PreviewImage::Word(pictures)) => {
            for (uri, image) in pictures.0.iter() {
                (uri, image.id()).hash(&mut hash);
            }
            Some(pictures.clone())
        }
        _ => None,
    };
    let cache = if preview.is_markdown && word.is_none() && src.contains("![") {
        attachments::image_decode_generation().hash(&mut hash);
        attachments::shared_waker_image_cache(s.services.waker.as_ref())
    } else {
        None
    };
    memo("file-preview-text", hash.finish(), || {
        let rendered = if preview.is_markdown {
            let workspace_id = preview.workspace_id.clone();
            let root = workspace.map(str::to_owned);
            let image_root = root.clone();
            let origin = url::Url::from_file_path(&preview.path).ok();
            let image_origin = origin.clone();
            // Rune only holds ready images. Keep pending handles attached to
            // this document so the weak decode cache can finish in the background.
            let pending = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
            let decoding = pending.clone();
            let can_zoom = s.route().active_thread_id.is_some();
            let doc = Markdown::new(src.to_string())
                .style(markdown_style(k, t, false, None))
                .tasks_read_only()
                .scroll_wide(true)
                .selectable(true)
                .missing_image(rune_kit::MissingImage::AltText)
                .images(move |uri| {
                    let image = match &word {
                        Some(pictures) => pictures.0.get(uri).cloned(),
                        None => attachments::decode_image_from_uri(
                            &document_reference(image_origin.as_ref(), uri),
                            image_root.as_deref(),
                            cache.as_deref(),
                        ),
                    }?;
                    if image.size().is_none() {
                        decoding.borrow_mut().push(image.clone());
                    }
                    Some(image)
                })
                .image_frame(move |el, frame| {
                    let el = el.image_menu(rune::ImageMenu::new(frame.image));
                    if can_zoom {
                        attachments::expandable_document_image(el, frame.image, frame.alt)
                    } else {
                        el.cursor(rune::Cursor::Default)
                    }
                })
                .on_link_tx(move |s: &mut AppState, url, _| {
                    if url.starts_with('#') {
                        return;
                    }
                    if let Some(path) = attachments::resolve_safe_local_path(
                        &document_reference(origin.as_ref(), url),
                        root.as_deref(),
                    ) {
                        s.dispatch(Action::Native(NativeAction::LoadFilePreview {
                            workspace_id: workspace_id.clone(),
                            path: path.to_string_lossy().into_owned(),
                        }));
                    } else if url.starts_with("https://") || url.starts_with("http://") {
                        s.dispatch(Action::Shell(ShellAction::RequestExternalUrl(url.into())));
                    }
                })
                .build(k)
                .key("file-preview-markdown")
                .w_full()
                .min_w(0.);
            if pending.borrow().is_empty() {
                doc
            } else {
                doc.data(pending.take())
            }
        } else {
            source_view(&preview.path, src, k, t).unwrap_or_else(|| {
                text(src)
                    .font(t.code)
                    .color(t.text_base)
                    .wrap()
                    .selectable(true)
                    .w_full()
            })
        };
        let mut body = col().w_full().min_w(0.).child(rendered);
        if end < content.len() {
            body = body.child(
                text("Preview truncated. Open in the default app to read the full file.")
                    .font(t.caption)
                    .color(t.warning)
                    .wrap(),
            );
        }
        body
    })
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::time::{Duration, Instant};

    use base64::Engine as _;
    use rune::{Cx, Env, Runtime};

    use super::super::tests::{build_stored_zip, encode_png_slide_data_url};
    use super::*;
    use crate::native::file_preview_read::{DEFAULT_PREVIEW_MAX_BYTES, load_file_preview_state};

    fn read_file(name: &str, bytes: &[u8], limit: usize) -> FilePreviewState {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(name);
        fs::write(&path, bytes).unwrap();
        load_file_preview_state(&[dir.path().to_owned()], "ws", &path, limit).unwrap()
        // The directory is removed here. Subsequent page requests and images
        // must continue working exclusively from the authorized read.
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

    #[test]
    fn docx_renders_headings_tables_and_embedded_pictures() {
        let doc =
            br#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"
             xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"
             xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"><w:body>
          <w:p><w:pPr><w:pStyle w:val="Title"/></w:pPr><w:r><w:t>Budget</w:t></w:r></w:p>
          <w:p><w:r><w:rPr><w:b/></w:rPr><w:t>Profit</w:t></w:r>
              <w:del><w:r><w:t>removed</w:t></w:r></w:del></w:p>
          <w:tbl><w:tr><w:tc><w:p><w:r><w:t>Amount</w:t></w:r></w:p></w:tc></w:tr>
                 <w:tr><w:tc><w:p><w:r><w:t>123</w:t></w:r></w:p></w:tc></w:tr></w:tbl>
          <w:p><w:r><w:drawing><a:blip r:embed="rId1"/></w:drawing></w:r></w:p>
          <w:p><w:r><w:drawing><a:blip r:embed="rId2"/></w:drawing></w:r></w:p>
          <w:sectPr><w:headerReference r:id="rHead"/><w:footerReference r:id="rFoot"/></w:sectPr>
        </w:body></w:document>"#;
        let rels = br#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
          <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="media/image1.png"/>
          <Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="media/image1.png" TargetMode="External"/>
          <Relationship Id="rHead" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/header" Target="header2.xml"/>
          <Relationship Id="rFoot" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/footer" Target="footer1.xml"/>
        </Relationships>"#;
        let url = encode_png_slide_data_url(64, 64, [35, 120, 200]);
        let png = base64::engine::general_purpose::STANDARD
            .decode(url.split_once(',').unwrap().1)
            .unwrap();
        let bytes = build_stored_zip(&[
            ("word/document.xml", doc),
            ("word/_rels/document.xml.rels", rels),
            ("word/media/image1.png", &png),
            (
                "word/header2.xml",
                b"<hdr><p><r><t>Finance</t></r></p></hdr>",
            ),
            (
                "word/footer1.xml",
                b"<ftr><p><r><t>Confidential</t></r></p></ftr>",
            ),
        ]);
        let preview = read_file("budget.docx", &bytes, DEFAULT_PREVIEW_MAX_BYTES);
        assert_eq!(preview.error, None);
        let content = preview.content.as_deref().unwrap();
        assert!(content.starts_with("Finance") && content.contains("# Budget"));
        assert!(content.trim().ends_with("Confidential"));
        assert!(content.contains("**Profit**") && !content.contains("removed"));
        assert!(content.contains("| Amount |\n| --- |\n| 123 |"));
        let Some(PreviewImage::Word(images)) = &preview.image else {
            panic!("missing Word media")
        };
        assert_eq!(images.0.len(), 1);
        assert_eq!(images.0["word-image-0"].size(), Some([64, 64]));
        let rt = runtime(preview);
        rect(&rt, "file-preview-markdown");
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.label.as_deref() == Some("Embedded picture")
                    && e.rect[2] == 64.
                    && e.rect[3] == 64.),
            "Word image should be drawn at its intrinsic size"
        );
        let capped = read_file("budget.docx", &bytes, 20);
        assert!(capped.truncated && capped.error.is_some() && capped.image.is_none());
    }

    fn two_page_pdf() -> Vec<u8> {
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

    fn page(rt: &Runtime<AppState>) -> &PdfPreview {
        let Some(PreviewImage::Pdf(pdf)) = &rt.state.active_file_preview.as_ref().unwrap().image
        else {
            panic!("missing PDF page")
        };
        pdf
    }

    #[test]
    fn pdf_navigation_uses_the_open_snapshot_and_zooms() {
        let bytes = two_page_pdf();
        let mut rt = runtime(read_file("report.pdf", &bytes, DEFAULT_PREVIEW_MAX_BYTES));
        let fitted = rect(&rt, "pdf-page");
        assert_eq!((page(&rt).current_page, page(&rt).page_count()), (0, 2));
        assert_eq!(page(&rt).zoom_mode, PdfZoomMode::FitWidth);
        assert_eq!(
            &page(&rt).cached_page_pixels(0).unwrap().rgba()[..4],
            &[255, 0, 0, 255]
        );
        // Zoom in enlarges the page beyond fit-width and keeps page 0 anchored.
        click(&mut rt, "pdf-zoom-in");
        assert_eq!(page(&rt).zoom_mode, PdfZoomMode::Custom);
        assert!(page(&rt).zoom > 1.0);
        let zoomed_w = rect(&rt, "pdf-page")[2];
        assert!(
            zoomed_w > fitted[2],
            "zoom in must enlarge the page: fitted={fitted:?} zoomed_w={zoomed_w}"
        );
        // Zoom out returns to fit-width (100%) and shrinks back.
        click(&mut rt, "pdf-zoom-out");
        let after_out = rect(&rt, "pdf-page")[2];
        assert!(
            after_out < zoomed_w,
            "zoom out must shrink page: fitted={fitted:?} zoomed_w={zoomed_w} after_out={after_out} zoom={}",
            page(&rt).zoom
        );
        // Toggle fit mode button resets custom zoom back to FitWidth, then FitPage.
        click(&mut rt, "pdf-zoom");
        assert_eq!(page(&rt).zoom_mode, PdfZoomMode::FitWidth);
        click(&mut rt, "pdf-zoom");
        assert_eq!(page(&rt).zoom_mode, PdfZoomMode::FitPage);
        click(&mut rt, "pdf-zoom");
        assert_eq!(page(&rt).zoom_mode, PdfZoomMode::FitWidth);
        // Jump to page 2 and verify background worker renders page 1 (green) and caches page 0 (red).
        click(&mut rt, "pdf-next");
        assert_eq!(page(&rt).current_page, 1);
        let start = Instant::now();
        while page(&rt).cached_page_pixels(1).is_none() {
            assert!(
                start.elapsed() < Duration::from_secs(5),
                "page worker did not respond"
            );
            if let Ok(event) = rt.state.services.event_rx.try_recv() {
                rt.state.apply_store_event(event);
            } else {
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        assert_eq!(
            &page(&rt).cached_page_pixels(1).unwrap().rgba()[..4],
            &[0, 255, 0, 255]
        );
        assert_eq!(
            &page(&rt).cached_page_pixels(0).unwrap().rgba()[..4],
            &[255, 0, 0, 255],
            "previous page must remain cached"
        );
    }

    #[test]
    fn pdf_scales_inside_side_tab_on_open_resize_and_zoom() {
        let bytes = two_page_pdf();
        let preview = read_file("report.pdf", &bytes, DEFAULT_PREVIEW_MAX_BYTES);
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
        crate::views::shell::side_tabs::open_file_tab(&mut state, path.clone(), title);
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
        let narrow = rect(&rt, "pdf-page");
        let expected_narrow = 420.0 - PDF_PAGE_PADDING * 2.0 - 2.0;
        assert!(
            (narrow[2] - expected_narrow).abs() < 1.5,
            "narrow side tab must fit width: got {narrow:?}, expected ~{expected_narrow}"
        );
        assert!(
            (narrow[2] / narrow[3] - 1.25).abs() < 0.02,
            "aspect ratio must match 100x80 PDF: {narrow:?}"
        );

        // Widen the side tab (e.g. pane drag or maximize): page must scale up immediately.
        rt.update(|s, _| s.shell_ui.preview_maximized = true);
        rt.frame(0.);
        rt.frame(0.05);
        let wide = rect(&rt, "pdf-page");
        let expected_wide = 900.0 - PDF_PAGE_PADDING * 2.0 - 2.0;
        assert!(
            (wide[2] - expected_wide).abs() < 1.5,
            "wide side tab must scale up to fit width: got {wide:?}, expected ~{expected_wide}"
        );

        // Zoom in must update both active preview and side tab cache copy.
        click(&mut rt, "pdf-zoom-in");
        let zoomed = rect(&rt, "pdf-page");
        assert!(
            zoomed[2] > wide[2] + 50.0,
            "zoom in inside side tab must enlarge page: wide={wide:?} zoomed={zoomed:?}"
        );
        let cached = rt.state.shell_ui.open_file_previews.get(&path).unwrap();
        let Some(PreviewImage::Pdf(cached_pdf)) = &cached.image else {
            panic!("cached side tab must stay PDF");
        };
        assert_eq!(cached_pdf.zoom_mode, PdfZoomMode::Custom);
        assert!((cached_pdf.viewport.0 - 900.0).abs() < 1.5);
    }

    #[test]
    fn invalid_or_incomplete_documents_do_not_start_the_viewer() {
        for name in ["report.pdf", "notes.docx"] {
            let invalid = read_file(name, b"invalid", 4096);
            assert!(invalid.error.is_some() && invalid.image.is_none());
        }
        let capped = read_file("report.pdf", &two_page_pdf(), 8);
        assert!(capped.truncated && capped.error.is_some() && capped.image.is_none());
        let xml = br#"<!DOCTYPE document [<!ENTITY label "invalid">]><document><body><p><r><t>&label;</t></r></p></body></document>"#;
        let zip = build_stored_zip(&[("word/document.xml", xml)]);
        assert!(
            read_file("bad.docx", &zip, DEFAULT_PREVIEW_MAX_BYTES)
                .error
                .is_some()
        );
    }

    #[test]
    fn markdown_references_use_document_location_and_workspace_boundary() {
        let ws = tempfile::tempdir().unwrap();
        let root = ws.path().to_str();
        let origin = url::Url::from_file_path(ws.path().join("docs/guide.md")).unwrap();
        let image = ws.path().join("sales chart.png");
        fs::write(&image, b"data").unwrap();
        let resolve = |href| {
            attachments::resolve_safe_local_path(&document_reference(Some(&origin), href), root)
        };
        assert_eq!(
            resolve("../sales%20chart.png"),
            Some(cowork_config::canonicalize_sync(&image))
        );
        assert!(resolve("../../outside.png").is_none());
        assert!(resolve("https://example.org/chart.png").is_none());
    }

    #[test]
    fn markdown_and_code_choose_distinct_read_only_views() {
        let md = read_file(
            "notes.markdown",
            b"# Notes\n\n[link](https://example.org)",
            4096,
        );
        rect(&runtime(md), "file-preview-markdown");
        let source = "fn example() {\n    let s = \"~~~~\";\n}\n";
        let (k, _) = crate::theme::build_kit(false, false, false);
        assert!(!source_spans("demo.rs", source, &k).unwrap().is_empty());
        let file = read_file("demo.rs", source.as_bytes(), 4096);
        let rt = runtime(file);
        rect(&rt, "file-preview-code");
        rect(&rt, "file-preview-lines");
    }
}
