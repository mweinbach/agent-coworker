//! Optional GPU PDF page rendering powered by Darkline's `reader-render-gpu` (vello on Rune's
//! shared `rune-gpu` device). Enabled unless `READER_GPU=0`.
//!
//! Pages stay on CPU tiles for the first frame so opening a window or PDF never blocks on shader
//! compilation. Once a PDF is open, the vello pipelines compile on a background worker (with a
//! BLAKE3-verified `PipelineCache` persisted under the app cache directory), display lists are
//! encoded into [`PageScene`]s on up to two background workers, and once every visible page has a
//! scene (or is marked CPU-only), the compositor paints them directly into Rune's frame pass at
//! any zoom. Pages without a display list (soft masks, pattern stencils), pipeline errors, GPU
//! stalls, or repeated device losses fall back seamlessly to `reader-core`'s CPU `PageRenderer`.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::time::{Duration, Instant};

use reader_core::display::ListOptions;
use reader_core::display::vello_cpu::kurbo::Affine;
use reader_core::display::vello_cpu::peniko::Color;
use reader_core::{Document, TileKey};
use reader_render_gpu::{
    Clip, Gpu, PageScene, Placement, Presenter, Renderer, target_texture, wgpu,
};
use rune::{El, Waker};

use crate::state::AppState;

/// Effect slot tag prefix (`MARK | page`).
const MARK: u32 = 0x7000_0000;
/// Maximum recording scale for display lists (vectors remain sharp past this at any zoom).
const MAX_SCALE: f32 = 8.0;
/// Maximum cached `PageScene`s across open documents, evicted LRU.
const KEEP: usize = 24;
/// Background scene-encoding worker threads (started lazily on first `want`).
const WORKERS: usize = 2;
/// Pipeline-cache file magic header.
const CACHE_MAGIC: &[u8; 8] = b"CWGPUPC1";
/// Maximum wait for in-flight pipeline compilation before process exit.
const SETTLE_TIMEOUT: Duration = Duration::from_secs(10);

const CPU_FOR_NOW: u8 = 0;
const RACING: u8 = 1;
const READY: u8 = 2;

/// Set when GPU page rendering cannot be used for this session; falls back to CPU tiles.
static FAILED: AtomicBool = AtomicBool::new(false);
/// Active pipeline-compilation threads joined by [`settle`] on exit so GPU drivers are not torn
/// down underneath an in-flight shader compile.
static BUILDS: Mutex<Vec<std::thread::JoinHandle<()>>> = Mutex::new(Vec::new());

pub(crate) fn enabled() -> bool {
    std::env::var("READER_GPU").map_or(true, |v| v != "0")
}

/// Joins any in-flight pipeline-compilation worker before the process tears down the GPU driver.
pub fn settle() {
    let builds = std::mem::take(&mut *BUILDS.lock().unwrap_or_else(|e| e.into_inner()));
    let start = Instant::now();
    for handle in builds {
        while !handle.is_finished() && start.elapsed() < SETTLE_TIMEOUT {
            std::thread::sleep(Duration::from_millis(5));
        }
        if handle.is_finished() {
            let _ = handle.join();
        } else {
            tracing::warn!(
                "PDF GPU pipelines still compiling after {SETTLE_TIMEOUT:?}; skipping join"
            );
            break;
        }
    }
}

fn cache_file() -> Option<PathBuf> {
    Some(
        dirs::cache_dir()?
            .join("com.cowork.desktop")
            .join("pdf-gpu-pipelines.bin"),
    )
}

fn build_id() -> String {
    format!("{} {}", env!("CARGO_PKG_VERSION"), std::env::consts::ARCH)
}

fn load_cache(file: &Path) -> Option<Vec<u8>> {
    let bytes = std::fs::read(file).ok()?;
    let rest = bytes.strip_prefix(CACHE_MAGIC.as_slice())?;
    let (len, rest) = rest.split_first_chunk::<2>()?;
    let (id, rest) = rest.split_at_checked(u16::from_le_bytes(*len) as usize)?;
    let (sum, data) = rest.split_first_chunk::<32>()?;
    if id != build_id().as_bytes() {
        return None;
    }
    let mut hasher = blake3::Hasher::new();
    hasher.update(&bytes[..CACHE_MAGIC.len() + 2 + id.len()]);
    hasher.update(data);
    (hasher.finalize() == blake3::Hash::from(*sum)).then(|| data.to_vec())
}

fn save_cache(file: &Path, data: &[u8]) {
    let id = build_id();
    let mut out = Vec::with_capacity(CACHE_MAGIC.len() + 2 + id.len() + 32 + data.len());
    out.extend_from_slice(CACHE_MAGIC);
    out.extend_from_slice(&(id.len() as u16).to_le_bytes());
    out.extend_from_slice(id.as_bytes());
    let mut hasher = blake3::Hasher::new();
    hasher.update(&out);
    hasher.update(data);
    out.extend_from_slice(hasher.finalize().as_bytes());
    out.extend_from_slice(data);
    if let Some(dir) = file.parent()
        && reader_core::private::dir(dir).is_ok()
    {
        let _ = reader_core::private::write(file, &out);
    }
}

pub(crate) fn scene_scale(rs: f32) -> f32 {
    TileKey::quantize(rs.clamp(0.1, MAX_SCALE)) as f32 / 256.0
}

/// Effect slot placed over a PDF page; [`PdfCompositor`] paints the encoded scene into it.
pub(crate) fn effect_slot(doc_id: u64, page: usize) -> El {
    rune::effect(MARK | (page as u32 & 0x00FF_FFFF)).effect_data([
        doc_id as f32,
        page as f32,
        0.0,
        0.0,
    ])
}

#[derive(Clone, Default)]
struct Entry {
    scene: Option<Arc<PageScene>>,
    wanted: f32,
    layers: u64,
    cpu_only: bool,
    tick: u64,
    stale: bool,
}

struct Job {
    doc: Document,
    page: usize,
    scale: f32,
    layers: u64,
}

#[derive(Default)]
struct State {
    map: HashMap<(u64, usize), Entry>,
    queue: Vec<Job>,
    building: HashSet<(u64, usize, u32)>,
    tick: u64,
    waker: Option<Waker>,
    failed: HashSet<u64>,
    shutdown: bool,
}

/// Lazily spawned background [`PageScene`] cache shared between `PdfViewerState` and
/// [`PdfCompositor`].
pub(crate) struct PdfGpuScenes {
    shared: Arc<(Mutex<State>, Condvar)>,
    landed: Arc<AtomicBool>,
    ready: AtomicU8,
    started: AtomicBool,
    workers: Mutex<Vec<std::thread::JoinHandle<()>>>,
}

impl PdfGpuScenes {
    pub(crate) fn new() -> Option<Self> {
        if !enabled() || FAILED.load(Ordering::Relaxed) {
            return None;
        }
        Some(Self {
            shared: Arc::default(),
            landed: Arc::new(AtomicBool::new(false)),
            ready: AtomicU8::new(CPU_FOR_NOW),
            started: AtomicBool::new(false),
            workers: Mutex::new(Vec::new()),
        })
    }

    fn start(&self) {
        if self.started.swap(true, Ordering::AcqRel) {
            return;
        }
        let mut handles = self.workers.lock().unwrap_or_else(|e| e.into_inner());
        for n in 0..WORKERS {
            let shared = Arc::clone(&self.shared);
            let landed = Arc::clone(&self.landed);
            if let Ok(handle) = std::thread::Builder::new()
                .name(format!("cowork-pdf-gpu-{n}"))
                .spawn(move || worker(shared, landed))
            {
                handles.push(handle);
            }
        }
    }

    fn clear(&self) {
        let (lock, cv) = &*self.shared;
        let mut st = lock.lock().unwrap_or_else(|e| e.into_inner());
        if st.map.is_empty() && st.queue.is_empty() {
            return;
        }
        st.map.clear();
        st.queue.clear();
        drop(st);
        cv.notify_all();
    }

    pub(crate) fn on_gpu(&self) -> bool {
        !FAILED.load(Ordering::Relaxed) && self.ready.load(Ordering::Acquire) == READY
    }

    pub(crate) fn is_racing(&self) -> bool {
        !FAILED.load(Ordering::Relaxed) && self.ready.load(Ordering::Acquire) == RACING
    }

    pub(crate) fn set_waker(&self, waker: Waker) {
        self.shared
            .0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .waker = Some(waker);
    }

    fn landed_waker(&self) -> Option<Waker> {
        let waker = self
            .shared
            .0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .waker
            .clone()?;
        let landed = Arc::clone(&self.landed);
        Some(Arc::new(move || {
            landed.store(true, Ordering::Release);
            waker();
        }))
    }

    fn set_ready(&self, state: u8) {
        self.ready.store(state, Ordering::Release);
        self.landed.store(true, Ordering::Release);
        let waker = self
            .shared
            .0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .waker
            .clone();
        if let Some(w) = waker {
            w();
        }
    }

    pub(crate) fn take_landed(&self) -> bool {
        self.landed.swap(false, Ordering::AcqRel)
    }

    pub(crate) fn want(&self, doc: &Document, pages: impl IntoIterator<Item = usize>, scale: f32) {
        if FAILED.load(Ordering::Relaxed) {
            self.clear();
            return;
        }
        self.start();
        let scale = scene_scale(scale);
        let (lock, cv) = &*self.shared;
        let mut st = lock.lock().unwrap_or_else(|e| e.into_inner());
        st.tick = st.tick.wrapping_add(1);
        let tick = st.tick;
        let (id, layers) = (doc.id(), doc.layer_generation());
        if st.failed.contains(&id) {
            return;
        }
        let mut planned = 0usize;
        let mut queue = Vec::new();
        for page in pages {
            if planned >= KEEP {
                break;
            }
            let building = st.building.contains(&(id, page, scale.to_bits()));
            let entry = st.map.entry((id, page)).or_default();
            if entry.tick == tick {
                continue;
            }
            entry.tick = tick;
            planned += 1;
            if entry.cpu_only
                || building
                || (!entry.stale
                    && entry.layers == layers
                    && entry.wanted == scale
                    && entry.scene.as_ref().is_some_and(|s| s.scale() == scale))
            {
                continue;
            }
            entry.wanted = scale;
            queue.push(Job {
                doc: doc.clone(),
                page,
                scale,
                layers,
            });
        }
        st.queue = queue;
        if st.map.len() > KEEP {
            let mut ticks: Vec<((u64, usize), u64)> =
                st.map.iter().map(|(k, e)| (*k, e.tick)).collect();
            ticks.sort_by_key(|(_, t)| std::cmp::Reverse(*t));
            for (k, _) in ticks.into_iter().skip(KEEP) {
                st.map.remove(&k);
            }
        }
        drop(st);
        cv.notify_all();
    }

    pub(crate) fn replace_doc(
        &self,
        old: u64,
        new: u64,
        pairs: &[(usize, usize)],
        redrawn: &HashSet<usize>,
    ) {
        let (lock, cv) = &*self.shared;
        let mut st = lock.lock().unwrap_or_else(|e| e.into_inner());
        let olds: HashMap<usize, Entry> = st
            .map
            .iter()
            .filter(|((d, _), _)| *d == old)
            .map(|((_, p), e)| (*p, e.clone()))
            .collect();
        for &(p, q) in pairs {
            if let Some(entry) = olds.get(&p) {
                st.map.insert((new, q), entry.clone());
            }
        }
        for &q in redrawn {
            match olds.get(&q) {
                Some(entry) if entry.cpu_only => {
                    st.map.insert(
                        (new, q),
                        Entry {
                            scene: None,
                            ..entry.clone()
                        },
                    );
                }
                Some(entry) if entry.scene.is_some() => {
                    st.map.insert(
                        (new, q),
                        Entry {
                            stale: true,
                            ..entry.clone()
                        },
                    );
                }
                _ => {}
            }
        }
        st.queue.retain(|j| j.doc.id() != old);
        if st.failed.remove(&old) {
            st.failed.insert(new);
        }
        drop(st);
        cv.notify_all();
    }

    pub(crate) fn forget(&self, doc_id: u64) {
        let (lock, cv) = &*self.shared;
        let mut st = lock.lock().unwrap_or_else(|e| e.into_inner());
        st.map.retain(|(d, _), _| *d != doc_id);
        st.queue.retain(|j| j.doc.id() != doc_id);
        st.failed.remove(&doc_id);
        drop(st);
        cv.notify_all();
    }

    fn has_all(&self, doc_id: u64, pages: std::ops::Range<usize>) -> bool {
        let st = self.shared.0.lock().unwrap_or_else(|e| e.into_inner());
        st.failed.contains(&doc_id)
            || pages.into_iter().all(|p| {
                st.map
                    .get(&(doc_id, p))
                    .is_some_and(|e| e.cpu_only || e.scene.is_some())
            })
    }

    pub(crate) fn get(&self, doc_id: u64, page: usize) -> Option<Arc<PageScene>> {
        if FAILED.load(Ordering::Relaxed) || self.ready.load(Ordering::Acquire) == CPU_FOR_NOW {
            return None;
        }
        let st = self.shared.0.lock().unwrap_or_else(|e| e.into_inner());
        if st.failed.contains(&doc_id) {
            return None;
        }
        st.map.get(&(doc_id, page)).and_then(|e| e.scene.clone())
    }

    pub(crate) fn has(&self, doc_id: u64, page: usize) -> bool {
        self.get(doc_id, page).is_some()
    }

    pub(crate) fn draws(&self, doc_id: u64, page: usize) -> bool {
        if FAILED.load(Ordering::Relaxed) || self.ready.load(Ordering::Acquire) != READY {
            return false;
        }
        let st = self.shared.0.lock().unwrap_or_else(|e| e.into_inner());
        !st.failed.contains(&doc_id) && !st.map.get(&(doc_id, page)).is_some_and(|e| e.cpu_only)
    }

    fn fail_docs(&self, docs: &[u64], why: &str) {
        let waker = {
            let mut st = self.shared.0.lock().unwrap_or_else(|e| e.into_inner());
            st.failed.extend(docs.iter().copied());
            st.waker.clone()
        };
        tracing::warn!(
            "PDF GPU rendering failed ({why}); falling back to CPU tiles for {} document(s)",
            docs.len()
        );
        self.landed.store(true, Ordering::Release);
        if let Some(w) = waker {
            w();
        }
    }

    fn fail_pages(&self, pages: &[(u64, usize)], why: &str) {
        let waker = {
            let mut st = self.shared.0.lock().unwrap_or_else(|e| e.into_inner());
            for &p in pages {
                let entry = st.map.entry(p).or_default();
                entry.cpu_only = true;
                entry.scene = None;
            }
            st.waker.clone()
        };
        tracing::warn!(
            "PDF GPU rendering failed ({why}); falling back to CPU tiles for {} page(s)",
            pages.len()
        );
        self.landed.store(true, Ordering::Release);
        if let Some(w) = waker {
            w();
        }
    }
}

impl Drop for PdfGpuScenes {
    fn drop(&mut self) {
        {
            let mut st = self.shared.0.lock().unwrap_or_else(|e| e.into_inner());
            st.shutdown = true;
            st.queue.clear();
        }
        self.shared.1.notify_all();
        let handles = std::mem::take(&mut *self.workers.lock().unwrap_or_else(|e| e.into_inner()));
        for h in handles {
            let _ = h.join();
        }
    }
}

fn worker(shared: Arc<(Mutex<State>, Condvar)>, landed: Arc<AtomicBool>) {
    let (lock, cv) = &*shared;
    loop {
        let job = {
            let mut st = lock.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                if st.shutdown {
                    return;
                }
                if !st.queue.is_empty() {
                    let job = st.queue.remove(0);
                    st.building
                        .insert((job.doc.id(), job.page, job.scale.to_bits()));
                    break job;
                }
                drop(st);
                reader_core::trim_thread_caches();
                st = lock.lock().unwrap_or_else(|e| e.into_inner());
                if st.shutdown || !st.queue.is_empty() {
                    continue;
                }
                st = cv.wait(st).unwrap_or_else(|e| e.into_inner());
            }
        };
        let id = job.doc.id();
        let key = (id, job.page, job.scale.to_bits());
        let size = job
            .doc
            .page_size(job.page)
            .map(|s| (s.w, s.h))
            .unwrap_or((1.0, 1.0));
        let list = job.doc.display_list(
            job.page,
            job.scale,
            ListOptions {
                no_zoom: false,
                ..ListOptions::default()
            },
        );
        let scene = list
            .as_ref()
            .map(|l| Arc::new(PageScene::from_list(l, job.page, size)));
        drop(list);
        job.doc.forget_lists(job.page..job.page + 1, true);
        let waker = {
            let mut st = lock.lock().unwrap_or_else(|e| e.into_inner());
            st.building.remove(&key);
            if let Some(entry) = st.map.get_mut(&(id, job.page))
                && job.layers >= entry.layers
            {
                match scene {
                    Some(s) => entry.scene = Some(s),
                    None if entry.stale => {
                        entry.cpu_only = true;
                        entry.scene = None;
                    }
                    None => entry.cpu_only = true,
                }
                entry.stale = job.layers != job.doc.layer_generation();
                entry.layers = job.layers;
            }
            st.waker.clone()
        };
        landed.store(true, Ordering::Release);
        if let Some(w) = waker {
            w();
        }
    }
}

type Compiling = mpsc::Receiver<reader_core::Result<(Renderer, Presenter)>>;

struct Engine {
    gpu: Gpu,
    renderer: Renderer,
    presenter: Presenter,
    target: Option<(wgpu::Texture, wgpu::TextureView)>,
    drawn: Vec<(usize, [f32; 4])>,
    unchecked: bool,
    stalls: u32,
    busy: bool,
}

impl Engine {
    fn failed(
        &mut self,
        scenes: Option<&PdfGpuScenes>,
        sites: &[(u32, [f32; 4], Arc<PageScene>, u64)],
        why: &str,
    ) {
        self.stalls += 1;
        let Some(scenes) = scenes else {
            return;
        };
        if self.stalls == 1 {
            let pages: Vec<(u64, usize)> = sites.iter().map(|s| (s.3, s.2.page())).collect();
            scenes.fail_pages(&pages, why);
        } else {
            let docs: Vec<u64> = sites.iter().map(|s| s.3).collect();
            scenes.fail_docs(&docs, why);
        }
    }
}

fn moved_only(
    drawn: &[(usize, [f32; 4])],
    now: &[(usize, [f32; 4])],
    (w, h): (u32, u32),
) -> Option<[f32; 2]> {
    let (first_then, first_now) = (drawn.first()?.1, now.first()?.1);
    let d = [first_now[0] - first_then[0], first_now[1] - first_then[1]];
    if drawn.len() != now.len() {
        return None;
    }
    let inside = |r: [f32; 4]| {
        [
            r[0].max(0.0),
            r[1].max(0.0),
            (r[0] + r[2]).min(w as f32),
            (r[1] + r[3]).min(h as f32),
        ]
    };
    for ((p, a), (q, b)) in drawn.iter().zip(now) {
        if p != q
            || (a[2] - b[2]).abs() > 1.0
            || (a[3] - b[3]).abs() > 1.0
            || (b[0] - a[0] - d[0]).abs() > 1.0
            || (b[1] - a[1] - d[1]).abs() > 1.0
        {
            return None;
        }
        let (then, shown) = (inside(*a), inside(*b));
        if shown[2] <= shown[0] || shown[3] <= shown[1] {
            continue;
        }
        if shown[0] - d[0] < then[0] - 1.0
            || shown[1] - d[1] < then[1] - 1.0
            || shown[2] - d[0] > then[2] + 1.0
            || shown[3] - d[1] > then[3] + 1.0
        {
            return None;
        }
    }
    Some(d)
}

fn build_pipelines(handle: rune::compose::GpuHandle, wake: Option<Waker>) -> Compiling {
    let (tx, rx) = mpsc::channel();
    if let Ok(thread) = std::thread::Builder::new()
        .name("cowork-pdf-pipelines".into())
        .spawn(move || {
            let file = cache_file();
            let cached = file.as_deref().and_then(load_cache);
            let t0 = Instant::now();
            let Some((built, cache)) = handle.with(|device, _| {
                let cache = reader_render_gpu::pipeline_cache(device, cached.as_deref());
                let errors = device.error_gen();
                let built = Renderer::with_cache(device, cache.clone()).and_then(|r| {
                    let presenter = Presenter::new(device);
                    if device.error_gen() != errors {
                        return Err(reader_core::Error::new(
                            reader_core::ErrorKind::Render,
                            "GPU page pipeline rejected",
                        ));
                    }
                    Ok((r, presenter))
                });
                (built, cache)
            }) else {
                return;
            };
            let elapsed_ms = t0.elapsed().as_secs_f64() * 1e3;
            let ok = built.is_ok();
            let built = built.map(|(mut renderer, presenter)| {
                let _ = handle.with(|device, queue| {
                    let gpu = Gpu {
                        device: device.clone(),
                        queue: queue.clone(),
                        adapter: String::new(),
                    };
                    let target = target_texture(device, 256, 256);
                    let view = target.create_view(&Default::default());
                    renderer.render_complete(&gpu, &view, 256, 256, Color::TRANSPARENT, &[])
                });
                (renderer, presenter)
            });
            let _ = tx.send(built);
            if let Some(w) = wake {
                w();
            }
            if ok
                && (cached.is_none() || elapsed_ms > 50.0)
                && let (Some(cache), Some(file)) = (cache, file)
                && let Some(data) = cache.get_data()
            {
                save_cache(&file, &data);
            }
        })
    {
        BUILDS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(thread);
    }
    rx
}

/// Rune compositor that renders active PDF [`PageScene`] effect slots via `reader-render-gpu`
/// and passes all other frames directly through `f.draw_ui()`.
#[derive(Default)]
pub struct PdfCompositor {
    key: Option<rune::compose::DeviceKey>,
    eng: Option<Engine>,
    losses: u32,
    pending: Option<Compiling>,
    settle_visible: bool,
    drew: bool,
}

impl PdfCompositor {
    pub fn new() -> Self {
        Self::default()
    }

    fn install(
        &mut self,
        gpu: Gpu,
        built: reader_core::Result<(Renderer, Presenter)>,
        scenes: Option<&PdfGpuScenes>,
    ) {
        match built {
            Ok((renderer, presenter)) => {
                tracing::info!("PDF GPU page renderer ready: {}", gpu.adapter);
                self.eng = Some(Engine {
                    gpu,
                    renderer,
                    presenter,
                    target: None,
                    drawn: Vec::new(),
                    unchecked: false,
                    stalls: 0,
                    busy: false,
                });
                if let Some(s) = scenes
                    && !s.on_gpu()
                {
                    self.settle_visible = true;
                    s.set_ready(RACING);
                }
            }
            Err(err) => {
                tracing::warn!("PDF GPU page renderer unavailable, using CPU tiles: {err}");
                FAILED.store(true, Ordering::Relaxed);
                if let Some(s) = scenes {
                    s.landed.store(true, Ordering::Release);
                }
            }
        }
    }
}

impl rune::Compositor<AppState> for PdfCompositor {
    fn supports_cpu(&self) -> bool {
        true
    }

    fn partial_frames(&self) -> bool {
        true
    }

    fn draws_own(&self) -> bool {
        self.drew
    }

    fn animating(&self) -> bool {
        self.eng.as_ref().is_some_and(|e| e.unchecked || e.busy)
    }

    fn release_gpu(&mut self) {
        self.eng = None;
        self.key = None;
        self.pending = None;
        self.losses += 1;
        if self.losses >= 2 {
            tracing::warn!("PDF GPU device lost repeatedly; disabling GPU PDF rendering");
            FAILED.store(true, Ordering::Relaxed);
        }
    }

    fn render(&mut self, f: &mut rune::Frame<'_, AppState>) {
        self.drew = false;
        let has_gpu_pdf = enabled()
            && !FAILED.load(Ordering::Relaxed)
            && f.rt.state.preview_ui.pdf.gpu.is_some()
            && f.rt.state.preview_ui.pdf.has_open_docs();
        if !has_gpu_pdf {
            f.draw_ui();
            return;
        }

        let make_gpu = |f: &rune::Frame<'_, AppState>| Gpu {
            device: f.device.clone(),
            queue: f.queue.clone(),
            adapter: f.adapter().map(|a| a.get_info().name).unwrap_or_default(),
        };

        if self.key != Some(f.device_key()) && self.pending.is_none() {
            self.key = Some(f.device_key());
            self.eng = None;
            let wake =
                f.rt.state
                    .preview_ui
                    .pdf
                    .gpu
                    .as_ref()
                    .and_then(|g| g.landed_waker())
                    .or_else(|| f.rt.state.services.poll_waker.clone());
            if let Some(handle) = f.gpu_handle() {
                self.pending = Some(build_pipelines(handle, wake));
            } else {
                let gpu = make_gpu(f);
                self.install(
                    gpu,
                    Err(reader_core::Error::new(
                        reader_core::ErrorKind::Unsupported,
                        "no GPU handle",
                    )),
                    f.rt.state.preview_ui.pdf.gpu.as_ref(),
                );
            }
            f.restore_device_callbacks();
        }

        if let Some(rx) = &self.pending {
            match rx.try_recv() {
                Ok(built) => {
                    self.pending = None;
                    if self.key == Some(f.device_key()) {
                        let gpu = make_gpu(f);
                        self.install(gpu, built, f.rt.state.preview_ui.pdf.gpu.as_ref());
                    }
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.pending = None;
                    if self.key == Some(f.device_key()) {
                        let gpu = make_gpu(f);
                        self.install(
                            gpu,
                            Err(reader_core::Error::new(
                                reader_core::ErrorKind::Unsupported,
                                "GPU device unavailable during pipeline build",
                            )),
                            f.rt.state.preview_ui.pdf.gpu.as_ref(),
                        );
                    }
                }
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }

        if self.settle_visible
            && let Some(gpu_scenes) = &f.rt.state.preview_ui.pdf.gpu
        {
            let visible = f.rt.state.preview_ui.pdf.active_visible_pages();
            if visible
                .as_ref()
                .is_none_or(|(doc, pages)| gpu_scenes.has_all(*doc, pages.clone()))
            {
                self.settle_visible = false;
                gpu_scenes.set_ready(READY);
                if let Some((doc_id, pages)) = visible {
                    f.rt.state
                        .preview_ui
                        .pdf
                        .forget_cpu_tiles_for_gpu(doc_id, pages);
                }
            }
        }

        let Some(eng) = self.eng.as_mut() else {
            f.draw_ui();
            return;
        };

        let mut sites: Vec<(u32, [f32; 4], Arc<PageScene>, u64)> = Vec::new();
        if let Some(scenes) = &f.rt.state.preview_ui.pdf.gpu {
            for (i, inst) in f.rt.instances.iter().enumerate() {
                if inst.params[1] != rune::render::KIND_EFFECT {
                    continue;
                }
                let mark = inst.border[0] as u32 | ((inst.border[1] as u32) << 16);
                if mark & 0xFFFF_0000 != MARK {
                    continue;
                }
                let doc_id = inst.uv[0] as u64;
                let page = inst.uv[1] as usize;
                if let Some(scene) = scenes.get(doc_id, page) {
                    sites.push((i as u32, inst.rect, scene, doc_id));
                }
            }
        }
        if sites.is_empty() {
            f.draw_ui();
            return;
        }

        let (w, h) = (f.size.0.max(1), f.size.1.max(1));
        if eng
            .target
            .as_ref()
            .is_none_or(|(t, _)| t.width() != w || t.height() != h)
        {
            let tex = target_texture(&eng.gpu.device, w, h);
            let view = tex.create_view(&Default::default());
            eng.target = Some((tex, view));
            eng.drawn.clear();
        }

        if eng.unchecked && eng.renderer.stalled() {
            eng.failed(
                f.rt.state.preview_ui.pdf.gpu.as_ref(),
                &sites,
                "frame timed out",
            );
            eng.unchecked = false;
            eng.drawn.clear();
            f.draw_ui();
            return;
        }

        let mut again = false;
        if eng.unchecked
            && let Some(ok) = eng.renderer.last_frame_ok(&eng.gpu, false)
        {
            eng.unchecked = false;
            again = !ok;
        }

        let drawn: Vec<(usize, [f32; 4])> = sites
            .iter()
            .map(|(_, r, s, _)| (Arc::as_ptr(s) as usize, *r))
            .collect();
        let view = &eng.target.as_ref().expect("target just created").1;
        let shift = if again || drawn == eng.drawn {
            None
        } else {
            moved_only(&eng.drawn, &drawn, (w, h))
        };
        let rendered = (drawn != eng.drawn && shift.is_none()) || again;
        if rendered {
            let placements: Vec<Placement<'_>> = sites
                .iter()
                .map(|(_, r, s, _)| Placement {
                    scene: s,
                    transform: Affine::translate((r[0] as f64, r[1] as f64))
                        * Affine::scale(r[2] as f64 / s.size().0.max(1.0) as f64),
                })
                .collect();
            let new_scene = drawn
                .iter()
                .any(|(p, _)| !eng.drawn.iter().any(|(q, _)| q == p));
            let res = if new_scene {
                eng.renderer
                    .render_complete(&eng.gpu, view, w, h, Color::TRANSPARENT, &placements)
                    .map(|_| false)
            } else {
                eng.renderer
                    .render(&eng.gpu, view, w, h, Color::TRANSPARENT, &placements)
                    .map(|_| true)
            };
            match res {
                Ok(unchecked) => {
                    eng.unchecked = unchecked;
                    eng.drawn = drawn;
                    eng.busy = true;
                }
                Err(err) => {
                    eng.failed(
                        f.rt.state.preview_ui.pdf.gpu.as_ref(),
                        &sites,
                        &err.to_string(),
                    );
                    eng.unchecked = false;
                    eng.drawn.clear();
                    f.draw_ui();
                    return;
                }
            }
        } else if eng.busy && !eng.unchecked && shift.is_none() {
            eng.renderer.free_work();
            eng.busy = false;
        }

        let rects: Vec<([f32; 4], Clip)> = sites
            .iter()
            .map(|(i, r, _, _)| {
                let inst = &f.rt.instances[*i as usize];
                let clip = Clip {
                    rect: inst.clip,
                    radii: rune::render::unpack_clip_radii(inst.fade[3]),
                };
                ([r[0], r[1], r[0] + r[2], r[1] + r[3]], clip)
            })
            .collect();
        let origin = shift.map_or([0.0, 0.0], |d| [-d[0], -d[1]]);
        eng.presenter.prepare(
            &eng.gpu.device,
            &eng.gpu.queue,
            view,
            &rects,
            (w, h),
            origin,
            !f.srgb_blend(),
        );
        let index: HashMap<u32, usize> = sites
            .iter()
            .enumerate()
            .map(|(n, (i, _, _, _))| (*i, n))
            .collect();
        let clear = f.rt.clear_color();
        f.prepare_ui();
        if !rendered && shift.is_none() {
            f.effects_unchanged();
        }
        let device = &eng.gpu.device;
        let presenter = &mut eng.presenter;
        self.drew = true;
        f.ui.draw_with(f.encoder, f.target, clear, &mut |pass, site| {
            if let Some(&n) = index.get(&site.index)
                && !site.in_layer
            {
                presenter.draw(device, pass, site.format, n);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use rune::Compositor as _;

    use super::*;

    #[test]
    fn release_gpu_clears_pending_pipeline_build() {
        let mut comp = PdfCompositor::new();
        let (_tx, rx) = mpsc::channel();
        comp.pending = Some(rx);
        comp.release_gpu();
        assert!(comp.pending.is_none());
        assert!(comp.key.is_none());
        assert!(comp.eng.is_none());
        assert_eq!(comp.losses, 1);
    }
}
