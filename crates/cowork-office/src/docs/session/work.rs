//! Lays out long documents away from the window.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use super::super::document::{Content, Docx};
use super::super::layout::{Cache, Limits, Options, Pages};

/// How long an edit waits for the pages. What is left then comes from another thread.
pub const SOON: Duration = Duration::from_millis(40);
/// Pages that are always there at once.
pub const FIRST_PAGES: usize = 40;
/// How long the other thread works before it shows how far it is. Later times are longer.
const FIRST_NEWS: Duration = Duration::from_millis(500);

/// Tells the app that something is ready to be taken in.
pub type Waker = Arc<dyn Fn() + Send + Sync>;

/// Who to tell. The app can say so after the work began.
#[derive(Clone, Default)]
pub struct Bell(Arc<Mutex<Option<Waker>>>);

impl std::fmt::Debug for Bell {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Bell")
    }
}

impl Bell {
    pub fn set(&self, waker: Option<Waker>) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = waker;
    }

    fn ring(&self) {
        let waker = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(waker) = waker.as_ref() {
            waker();
        }
    }
}

/// What a layout is made from.
#[derive(Debug, Clone)]
pub struct Job {
    pub docx: Docx,
    pub content: Content,
    pub options: Options,
    pub cache: Arc<Cache>,
    /// Whether to look for things that cannot be drawn when the layout is done.
    pub check: bool,
}

/// A layout that another thread works on. It stops when this is dropped.
#[derive(Debug)]
pub struct Work {
    cancel: Arc<AtomicBool>,
    news: Receiver<Arc<Pages>>,
}

impl Drop for Work {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

impl Work {
    /// Goes on with a document of which some pages are done, or only checks it when all are.
    pub fn start(job: Job, pages: Option<Arc<Pages>>, bell: Bell) -> Option<Self> {
        let cancel = Arc::new(AtomicBool::new(false));
        let (send, news) = channel();
        let stop = Arc::clone(&cancel);
        let work = move || {
            let limits = Limits {
                cancel: Some(&stop),
                ..Limits::default()
            };
            let mut done = pages;
            let mut time = FIRST_NEWS;
            let mut least = 0;
            while done.as_ref().is_none_or(|p| !p.is_complete()) {
                // What was laid out before is still in the cache, so starting over takes no time.
                let limits = Limits {
                    until: Some(Instant::now() + time),
                    least,
                    ..limits
                };
                let pages =
                    Pages::lay_out(&job.docx, &job.content, job.options, &job.cache, limits);
                if stop.load(Ordering::Relaxed) {
                    return;
                }
                time *= 2;
                least = pages.done() + 1;
                let pages = Arc::new(pages);
                done = pages.is_complete().then(|| Arc::clone(&pages));
                if send.send(pages).is_err() {
                    return;
                }
                bell.ring();
            }
            if let Some(pages) = done.filter(|_| job.check) {
                pages.check(limits);
                bell.ring();
            }
        };
        std::thread::Builder::new()
            .name("office-pages".into())
            .spawn(work)
            .ok()?;
        Some(Self { cancel, news })
    }

    /// The newest pages, and whether the work goes on.
    pub fn news(&self) -> (Option<Arc<Pages>>, bool) {
        let mut newest = None;
        loop {
            match self.news.try_recv() {
                Ok(pages) => newest = Some(pages),
                Err(TryRecvError::Empty) => return (newest, true),
                Err(TryRecvError::Disconnected) => return (newest, false),
            }
        }
    }

    /// Waits for the next pages. `None` when there will be no more.
    pub fn wait(&self) -> Option<Arc<Pages>> {
        self.news.recv().ok()
    }
}
