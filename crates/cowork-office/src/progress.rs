//! Lets another thread see how far a long read is, and stop it.

use std::cell::RefCell;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

pub const STOPPED: &str = "Opening was canceled.";

#[derive(Debug, Default)]
pub struct Progress {
    expected: AtomicU64,
    done: AtomicU64,
    is_stopped: AtomicBool,
}

thread_local! {
    static CURRENT: RefCell<Option<Arc<Progress>>> = const { RefCell::new(None) };
}

impl Progress {
    /// Runs work that reports here, on this thread and on those it starts for its parts.
    pub fn follow<T>(self: &Arc<Self>, run: impl FnOnce() -> T) -> T {
        let _restore = set(Some(self.clone()));
        run()
    }

    pub fn stop(&self) {
        self.is_stopped.store(true, Ordering::Relaxed);
    }

    pub fn is_stopped(&self) -> bool {
        self.is_stopped.load(Ordering::Relaxed)
    }

    /// From 0 to 1, or none while the amount of work is not known.
    pub fn share(&self) -> Option<f32> {
        let expected = self.expected.load(Ordering::Relaxed);
        let done = self.done.load(Ordering::Relaxed);
        (expected > 0).then(|| (done as f64 / expected as f64).min(1.0) as f32)
    }
}

/// Puts back what was set before, also after a panic.
pub(crate) struct Restore(Option<Arc<Progress>>);

impl Drop for Restore {
    fn drop(&mut self) {
        CURRENT.set(self.0.take());
    }
}

pub(crate) fn set(progress: Option<Arc<Progress>>) -> Restore {
    Restore(CURRENT.replace(progress))
}

pub(crate) fn current() -> Option<Arc<Progress>> {
    CURRENT.with_borrow(Clone::clone)
}

/// Adds work that will be reported with [`add`].
pub(crate) fn expect(amount: u64) {
    if let Some(progress) = current() {
        progress.expected.fetch_add(amount, Ordering::Relaxed);
    }
}

/// Reports work that is done. An error when nobody waits for it anymore.
pub(crate) fn add(amount: usize) -> Result<(), String> {
    let Some(progress) = current() else {
        return Ok(());
    };
    progress.done.fetch_add(amount as u64, Ordering::Relaxed);
    if progress.is_stopped() {
        return Err(STOPPED.into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sheets;

    fn sources() -> [(&'static str, Vec<u8>); 2] {
        let text = "1,two,3.5\n".repeat(30_000).into_bytes();
        let book = sheets::csv::read_csv(&text, "a.csv");
        [
            ("a.xlsx", sheets::write::to_xlsx(&book).unwrap()),
            ("a.csv", text),
        ]
    }

    #[test]
    fn reading_reports_all_of_its_work() {
        for (name, bytes) in sources() {
            let progress = Arc::new(Progress::default());
            assert_eq!(progress.share(), None);
            let book = progress.follow(|| sheets::read(&bytes, name)).unwrap();
            assert_eq!(book.sheets[0].rows.len(), 30_000);
            assert!(progress.share().unwrap() > 0.99, "{name} {progress:?}");
        }
        assert!(current().is_none());
    }

    #[test]
    fn a_stopped_read_ends_with_the_reason() {
        for (name, bytes) in sources() {
            let progress = Arc::new(Progress::default());
            progress.stop();
            let read = progress.follow(|| sheets::read(&bytes, name));
            assert_eq!(read.unwrap_err(), STOPPED, "{name}");
        }
    }
}
