//! Lazy background OCR for scanned PDF pages powered by Darkline's `reader-core` / `reader-ocr`.
//!
//! Uses Apple Vision on macOS, `Windows.Media.Ocr` on Windows, and PP-OCR (when models exist on
//! disk via `$READER_OCR_MODELS` or `~/.cache/reader-ocr/models`) elsewhere. Recognized words are
//! persisted in an on-disk [`OcrCache`] (skipped automatically for encrypted documents) and merged
//! straight into the open [`Document`]'s text layer so selection, copy, and find-in-PDF treat them
//! like native PDF text.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use reader_core::{CancelToken, Document, ErrorKind, OcrCache, OcrEngine, OcrParams};
use rune::Waker;

type PageKey = (u64, usize);

const WORKERS: usize = 2;
const APP_CACHE_ID: &str = "com.cowork.desktop";

static UNAVAILABLE_LOGGED: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum OcrState {
    Queued,
    Running,
    Done(usize),
    Nothing,
    Unavailable,
    Failed,
}

enum Event {
    Started(PageKey),
    Finished(PageKey, usize),
    Nothing(PageKey),
    Unavailable(PageKey, String),
    Failed(PageKey, String),
    Cancelled(PageKey),
}

struct Job {
    doc: Document,
    page: usize,
    force: bool,
}

#[derive(Default)]
struct Shared {
    queue: VecDeque<Job>,
    wanted: HashSet<PageKey>,
    running: Vec<(PageKey, CancelToken, bool)>,
    waker: Option<Waker>,
    shutdown: bool,
}

/// Outcome returned by [`PdfOcr::poll`].
#[derive(Default)]
pub(crate) struct OcrPoll {
    pub(crate) changed: bool,
    pub(crate) text_added_docs: HashSet<u64>,
}

/// Lazily started background OCR worker pool owned by `PdfViewerState`.
pub(crate) struct PdfOcr {
    states: HashMap<PageKey, OcrState>,
    shared: Arc<(Mutex<Shared>, Condvar)>,
    events: Receiver<Event>,
    tx: Sender<Event>,
    engine: Arc<Mutex<Option<OcrEngine>>>,
    cache: Option<OcrCache>,
    started: AtomicBool,
    workers: Mutex<Vec<std::thread::JoinHandle<()>>>,
}

impl Default for PdfOcr {
    fn default() -> Self {
        let (tx, events) = channel();
        let cache = OcrCache::default_dir(APP_CACHE_ID)
            .map(|dir| OcrCache::new(dir, OcrCache::DEFAULT_MAX_BYTES));
        Self {
            states: HashMap::new(),
            shared: Arc::default(),
            events,
            tx,
            engine: Arc::default(),
            cache,
            started: AtomicBool::new(false),
            workers: Mutex::new(Vec::new()),
        }
    }
}

impl PdfOcr {
    fn start(&self) {
        if self.started.swap(true, Ordering::AcqRel) {
            return;
        }
        let mut handles = self.workers.lock().unwrap_or_else(|e| e.into_inner());
        for i in 0..WORKERS {
            let shared = Arc::clone(&self.shared);
            let tx = self.tx.clone();
            let engine = Arc::clone(&self.engine);
            let cache = self
                .cache
                .as_ref()
                .map(|c| OcrCache::new(c.dir().to_path_buf(), OcrCache::DEFAULT_MAX_BYTES));
            if let Ok(handle) = std::thread::Builder::new()
                .name(format!("cowork-pdf-ocr-{i}"))
                .spawn(move || worker(shared, tx, engine, cache))
            {
                handles.push(handle);
            }
        }
    }

    pub(crate) fn set_waker(&self, waker: Waker) {
        self.shared
            .0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .waker = Some(waker);
    }

    pub(crate) fn state(&self, doc_id: u64, page: usize) -> Option<OcrState> {
        self.states.get(&(doc_id, page)).copied()
    }

    /// Requests OCR inspection for `pages` of `doc` (priority order). Pages that already finished
    /// or are running are skipped; non-forced in-flight pages outside `pages` are cancelled.
    pub(crate) fn want(&mut self, doc: &Document, pages: impl IntoIterator<Item = usize>) {
        let doc_id = doc.id();
        let list: Vec<usize> = pages.into_iter().collect();
        let mut to_queue = Vec::new();
        let mut wanted = HashSet::with_capacity(list.len());
        for page in list {
            let key = (doc_id, page);
            wanted.insert(key);
            if let std::collections::hash_map::Entry::Vacant(e) = self.states.entry(key) {
                e.insert(OcrState::Queued);
                to_queue.push(Job {
                    doc: doc.clone(),
                    page,
                    force: false,
                });
            }
        }
        if !to_queue.is_empty() {
            doc.hash_file_in_background();
            self.start();
        }
        let (lock, cv) = &*self.shared;
        let mut sh = lock.lock().unwrap_or_else(|e| e.into_inner());
        let Shared {
            queue,
            wanted: sh_wanted,
            running,
            ..
        } = &mut *sh;
        *sh_wanted = wanted;
        for (key, cancel, forced) in running.iter() {
            if !*forced && !sh_wanted.contains(key) {
                cancel.cancel();
            }
        }
        let mut evicted = Vec::new();
        queue.retain(|j| {
            let key = (j.doc.id(), j.page);
            let keep = j.force || sh_wanted.contains(&key);
            if !keep {
                evicted.push(key);
            }
            keep
        });
        queue.extend(to_queue);
        drop(sh);
        cv.notify_all();
        for key in evicted {
            if self.states.get(&key) == Some(&OcrState::Queued) {
                self.states.remove(&key);
            }
        }
    }

    /// Explicitly forces OCR on `page` (even when `doc.ocr_regions` would otherwise skip it).
    pub(crate) fn recognize_page(&mut self, doc: &Document, page: usize) {
        let key = (doc.id(), page);
        self.states.insert(key, OcrState::Queued);
        doc.hash_file_in_background();
        self.start();
        let (lock, cv) = &*self.shared;
        let mut sh = lock.lock().unwrap_or_else(|e| e.into_inner());
        sh.wanted.insert(key);
        sh.queue.retain(|j| (j.doc.id(), j.page) != key);
        sh.queue.push_front(Job {
            doc: doc.clone(),
            page,
            force: true,
        });
        drop(sh);
        cv.notify_all();
    }

    pub(crate) fn carry(&mut self, old: u64, new: u64, pairs: &[(usize, usize)]) {
        let mut to: HashMap<usize, Vec<usize>> = HashMap::new();
        for &(a, b) in pairs {
            to.entry(a).or_default().push(b);
        }
        let moved: Vec<(PageKey, OcrState)> = self.states.extract_if(|k, _| k.0 == old).collect();
        for ((_, p), st) in moved {
            if matches!(st, OcrState::Done(_) | OcrState::Nothing) {
                for &q in to.get(&p).into_iter().flatten() {
                    self.states.insert((new, q), st);
                }
            }
        }
    }

    pub(crate) fn forget(&mut self, doc_id: u64) {
        {
            let mut sh = self.shared.0.lock().unwrap_or_else(|e| e.into_inner());
            sh.queue.retain(|j| j.doc.id() != doc_id);
            sh.wanted.retain(|k| k.0 != doc_id);
            for (k, cancel, _) in &sh.running {
                if k.0 == doc_id {
                    cancel.cancel();
                }
            }
        }
        self.states.retain(|k, _| k.0 != doc_id);
    }

    pub(crate) fn poll(&mut self) -> OcrPoll {
        let mut out = OcrPoll::default();
        while let Ok(event) = self.events.try_recv() {
            match event {
                Event::Started(key) => {
                    if self.states.insert(key, OcrState::Running) != Some(OcrState::Running) {
                        out.changed = true;
                    }
                }
                Event::Finished(key, words) => {
                    self.states.insert(key, OcrState::Done(words));
                    if words > 0 {
                        out.text_added_docs.insert(key.0);
                    }
                    out.changed = true;
                }
                Event::Nothing(key) => {
                    self.states.insert(key, OcrState::Nothing);
                    out.changed = true;
                }
                Event::Unavailable(key, msg) => {
                    if !UNAVAILABLE_LOGGED.swap(true, Ordering::Relaxed) {
                        tracing::info!("PDF OCR unavailable on this system: {msg}");
                    }
                    self.states.insert(key, OcrState::Unavailable);
                    out.changed = true;
                }
                Event::Failed(key, msg) => {
                    tracing::warn!("PDF OCR failed on page {}: {msg}", key.1 + 1);
                    self.states.insert(key, OcrState::Failed);
                    out.changed = true;
                }
                Event::Cancelled(key) => {
                    if matches!(
                        self.states.get(&key),
                        Some(OcrState::Queued | OcrState::Running)
                    ) {
                        self.states.remove(&key);
                        out.changed = true;
                    }
                }
            }
        }
        out
    }
}

impl Drop for PdfOcr {
    fn drop(&mut self) {
        {
            let mut sh = self.shared.0.lock().unwrap_or_else(|e| e.into_inner());
            sh.shutdown = true;
            sh.queue.clear();
            for (_, cancel, _) in &sh.running {
                cancel.cancel();
            }
        }
        self.shared.1.notify_all();
        let handles = std::mem::take(&mut *self.workers.lock().unwrap_or_else(|e| e.into_inner()));
        for h in handles {
            let _ = h.join();
        }
    }
}

fn shared_engine(slot: &Mutex<Option<OcrEngine>>) -> Result<OcrEngine, String> {
    let mut guard = slot.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(engine) = guard.as_ref() {
        return Ok(engine.clone());
    }
    let engine = OcrEngine::platform_default(None, Vec::new(), false).map_err(|e| e.to_string())?;
    *guard = Some(engine.clone());
    Ok(engine)
}

fn wake(shared: &(Mutex<Shared>, Condvar)) {
    let waker = shared
        .0
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .waker
        .clone();
    if let Some(w) = waker {
        w();
    }
}

fn worker(
    shared: Arc<(Mutex<Shared>, Condvar)>,
    tx: Sender<Event>,
    engine: Arc<Mutex<Option<OcrEngine>>>,
    cache: Option<OcrCache>,
) {
    let (lock, cv) = &*shared;
    loop {
        let (job, cancel) = {
            let mut sh = lock.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                if sh.shutdown {
                    return;
                }
                if let Some(job) = sh.queue.pop_front() {
                    let key = (job.doc.id(), job.page);
                    if job.force || sh.wanted.contains(&key) {
                        let cancel = CancelToken::new();
                        sh.running.push((key, cancel.clone(), job.force));
                        break (job, cancel);
                    }
                    let _ = tx.send(Event::Cancelled(key));
                    continue;
                }
                drop(sh);
                reader_core::trim_thread_caches();
                sh = lock.lock().unwrap_or_else(|e| e.into_inner());
                if sh.shutdown || !sh.queue.is_empty() {
                    continue;
                }
                sh = cv
                    .wait_timeout(sh, Duration::from_secs(1))
                    .unwrap_or_else(|e| e.into_inner())
                    .0;
            }
        };
        let key = (job.doc.id(), job.page);
        let needs_ocr = if job.force {
            Ok(true)
        } else {
            job.doc.ocr_regions(job.page).map(|r| !r.is_empty())
        };
        let event = match needs_ocr {
            Ok(false) => Event::Nothing(key),
            Ok(true) => match shared_engine(&engine) {
                Err(msg) => Event::Unavailable(key, msg),
                Ok(ocr) => {
                    let _ = tx.send(Event::Started(key));
                    wake(&shared);
                    let params = OcrParams {
                        force: job.force,
                        ..OcrParams::default()
                    };
                    let mut res =
                        job.doc
                            .recognize_cached(job.page, &ocr, params, cache.as_ref(), &cancel);
                    if matches!(&res, Err(e) if e.kind != ErrorKind::Cancelled)
                        && !cancel.is_cancelled()
                    {
                        res = job.doc.recognize_cached(
                            job.page,
                            &ocr,
                            params,
                            cache.as_ref(),
                            &cancel,
                        );
                    }
                    match res {
                        Ok(page) => Event::Finished(key, page.word_count()),
                        Err(e) if e.kind == ErrorKind::Cancelled => Event::Cancelled(key),
                        Err(e) if e.kind == ErrorKind::Unsupported => {
                            Event::Unavailable(key, e.to_string())
                        }
                        Err(e) => Event::Failed(key, e.to_string()),
                    }
                }
            },
            Err(e) => Event::Failed(key, e.to_string()),
        };
        lock.lock()
            .unwrap_or_else(|e| e.into_inner())
            .running
            .retain(|(k, _, _)| *k != key);
        let _ = tx.send(event);
        wake(&shared);
    }
}
