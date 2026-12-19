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
    Started(PageKey, u64),
    Finished(PageKey, u64, usize),
    Nothing(PageKey, u64),
    Unavailable(PageKey, u64, String),
    Failed(PageKey, u64, String),
    Cancelled(PageKey, u64),
}

impl Event {
    fn key_and_id(&self) -> (PageKey, u64) {
        match self {
            Self::Started(k, id)
            | Self::Finished(k, id, _)
            | Self::Nothing(k, id)
            | Self::Unavailable(k, id, _)
            | Self::Failed(k, id, _)
            | Self::Cancelled(k, id) => (*k, *id),
        }
    }
}

struct Job {
    id: u64,
    doc: Document,
    page: usize,
    force: bool,
}

#[derive(Default)]
struct Shared {
    queue: VecDeque<Job>,
    wanted: HashSet<PageKey>,
    running: Vec<(u64, PageKey, CancelToken, bool)>,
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
    generations: HashMap<PageKey, u64>,
    next_job_id: u64,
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
            generations: HashMap::new(),
            next_job_id: 0,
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
                self.next_job_id = self.next_job_id.wrapping_add(1);
                let id = self.next_job_id;
                e.insert(OcrState::Queued);
                self.generations.insert(key, id);
                to_queue.push(Job {
                    id,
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
        for (_, key, cancel, forced) in running.iter() {
            if !*forced && !sh_wanted.contains(key) {
                cancel.cancel();
            }
        }
        let mut evicted = Vec::new();
        queue.retain(|j| {
            let key = (j.doc.id(), j.page);
            let keep = j.force || sh_wanted.contains(&key);
            if !keep {
                evicted.push((key, j.id));
            }
            keep
        });
        queue.extend(to_queue);
        drop(sh);
        cv.notify_all();
        for (key, job_id) in evicted {
            if self.generations.get(&key).copied() == Some(job_id) {
                self.generations.remove(&key);
                if self.states.get(&key) == Some(&OcrState::Queued) {
                    self.states.remove(&key);
                }
            }
        }
    }

    /// Explicitly forces OCR on `page` (even when `doc.ocr_regions` would otherwise skip it).
    pub(crate) fn recognize_page(&mut self, doc: &Document, page: usize) {
        let key = (doc.id(), page);
        self.next_job_id = self.next_job_id.wrapping_add(1);
        let id = self.next_job_id;
        self.states.insert(key, OcrState::Queued);
        self.generations.insert(key, id);
        doc.hash_file_in_background();
        self.start();
        let (lock, cv) = &*self.shared;
        let mut sh = lock.lock().unwrap_or_else(|e| e.into_inner());
        sh.wanted.insert(key);
        for (_, k, cancel, _) in &sh.running {
            if *k == key {
                cancel.cancel();
            }
        }
        sh.queue.retain(|j| (j.doc.id(), j.page) != key);
        sh.queue.push_front(Job {
            id,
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
        self.generations.retain(|k, _| k.0 != old);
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
            for (_, k, cancel, _) in &sh.running {
                if k.0 == doc_id {
                    cancel.cancel();
                }
            }
        }
        self.states.retain(|k, _| k.0 != doc_id);
        self.generations.retain(|k, _| k.0 != doc_id);
    }

    pub(crate) fn poll(&mut self) -> OcrPoll {
        let mut out = OcrPoll::default();
        while let Ok(event) = self.events.try_recv() {
            let (key, job_id) = event.key_and_id();
            if self.generations.get(&key).copied() != Some(job_id) {
                continue;
            }
            match event {
                Event::Started(_, _) => {
                    if self.states.insert(key, OcrState::Running) != Some(OcrState::Running) {
                        out.changed = true;
                    }
                }
                Event::Finished(_, _, words) => {
                    self.generations.remove(&key);
                    self.states.insert(key, OcrState::Done(words));
                    if words > 0 {
                        out.text_added_docs.insert(key.0);
                    }
                    out.changed = true;
                }
                Event::Nothing(_, _) => {
                    self.generations.remove(&key);
                    self.states.insert(key, OcrState::Nothing);
                    out.changed = true;
                }
                Event::Unavailable(_, _, msg) => {
                    self.generations.remove(&key);
                    if !UNAVAILABLE_LOGGED.swap(true, Ordering::Relaxed) {
                        tracing::info!("PDF OCR unavailable on this system: {msg}");
                    }
                    self.states.insert(key, OcrState::Unavailable);
                    out.changed = true;
                }
                Event::Failed(_, _, msg) => {
                    self.generations.remove(&key);
                    tracing::warn!("PDF OCR failed on page {}: {msg}", key.1 + 1);
                    self.states.insert(key, OcrState::Failed);
                    out.changed = true;
                }
                Event::Cancelled(_, _) => {
                    self.generations.remove(&key);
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
            for (_, _, cancel, _) in &sh.running {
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
                        sh.running.push((job.id, key, cancel.clone(), job.force));
                        break (job, cancel);
                    }
                    let _ = tx.send(Event::Cancelled(key, job.id));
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
        let job_id = job.id;
        let needs_ocr = if job.force {
            Ok(true)
        } else {
            job.doc.ocr_regions(job.page).map(|r| !r.is_empty())
        };
        let event = match needs_ocr {
            Ok(false) => Event::Nothing(key, job_id),
            Ok(true) => match shared_engine(&engine) {
                Err(msg) => Event::Unavailable(key, job_id, msg),
                Ok(ocr) => {
                    let _ = tx.send(Event::Started(key, job_id));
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
                        Ok(page) => Event::Finished(key, job_id, page.word_count()),
                        Err(e) if e.kind == ErrorKind::Cancelled => Event::Cancelled(key, job_id),
                        Err(e) if e.kind == ErrorKind::Unsupported => {
                            Event::Unavailable(key, job_id, e.to_string())
                        }
                        Err(e) => Event::Failed(key, job_id, e.to_string()),
                    }
                }
            },
            Err(e) => Event::Failed(key, job_id, e.to_string()),
        };
        lock.lock()
            .unwrap_or_else(|e| e.into_inner())
            .running
            .retain(|(id, _, _, _)| *id != job_id);
        let _ = tx.send(event);
        wake(&shared);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn poll_ignores_stale_job_events_for_superseded_or_forgotten_pages() {
        let mut ocr = PdfOcr::default();
        let key = (7, 2);
        ocr.states.insert(key, OcrState::Queued);
        ocr.generations.insert(key, 2);

        let _ = ocr.tx.send(Event::Started(key, 1));
        let _ = ocr.tx.send(Event::Finished(key, 1, 99));
        let _ = ocr.tx.send(Event::Cancelled(key, 1));
        let _ = ocr.tx.send(Event::Failed((8, 0), 3, "boom".into()));

        let poll = ocr.poll();
        assert!(!poll.changed);
        assert!(poll.text_added_docs.is_empty());
        assert_eq!(ocr.state(7, 2), Some(OcrState::Queued));
        assert_eq!(ocr.state(8, 0), None);

        let _ = ocr.tx.send(Event::Started(key, 2));
        let poll = ocr.poll();
        assert!(poll.changed);
        assert_eq!(ocr.state(7, 2), Some(OcrState::Running));

        let _ = ocr.tx.send(Event::Finished(key, 2, 12));
        let poll = ocr.poll();
        assert!(poll.changed);
        assert!(poll.text_added_docs.contains(&7));
        assert_eq!(ocr.state(7, 2), Some(OcrState::Done(12)));
        assert!(!ocr.generations.contains_key(&key));
    }

    #[test]
    fn forget_cancels_all_running_jobs_for_doc_and_clears_generations() {
        let mut ocr = PdfOcr::default();
        let cancel_old = CancelToken::new();
        let cancel_new = CancelToken::new();
        let cancel_other = CancelToken::new();
        {
            let mut sh = ocr.shared.0.lock().unwrap();
            sh.running.push((1, (7, 0), cancel_old.clone(), false));
            sh.running.push((2, (7, 0), cancel_new.clone(), true));
            sh.running.push((3, (9, 0), cancel_other.clone(), false));
            sh.running.retain(|(id, _, _, _)| *id != 1);
            assert_eq!(sh.running.len(), 2);
        }
        ocr.states.insert((7, 0), OcrState::Running);
        ocr.generations.insert((7, 0), 2);
        ocr.states.insert((9, 0), OcrState::Running);
        ocr.generations.insert((9, 0), 3);

        ocr.forget(7);
        assert!(!cancel_old.is_cancelled());
        assert!(cancel_new.is_cancelled());
        assert!(!cancel_other.is_cancelled());
        assert_eq!(ocr.state(7, 0), None);
        assert!(!ocr.generations.contains_key(&(7, 0)));
        assert_eq!(ocr.state(9, 0), Some(OcrState::Running));
        assert_eq!(ocr.generations.get(&(9, 0)), Some(&3));
    }
}
