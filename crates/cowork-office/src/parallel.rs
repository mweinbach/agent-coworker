//! Runs work on several threads and keeps its results in order.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

/// Enough to be fast on large files, and few enough to leave the computer usable.
const MAX_THREADS: usize = 8;
/// Formulas can nest deeply. Stack that is not used takes no memory.
const STACK_BYTES: usize = 64 << 20;

/// Calls `run` for each item. A single item runs on the calling thread.
pub fn map<T: Sync, R: Send + Sync>(items: &[T], run: impl Fn(&T) -> R + Sync) -> Vec<R> {
    let threads = std::thread::available_parallelism().map_or(1, usize::from);
    let threads = threads.min(MAX_THREADS).min(items.len());
    if threads < 2 {
        return items.iter().map(run).collect();
    }
    let next = AtomicUsize::new(0);
    let results: Vec<OnceLock<R>> = items.iter().map(|_| OnceLock::new()).collect();
    let progress = crate::progress::current();
    let work = || {
        let _restore = crate::progress::set(progress.clone());
        loop {
            let index = next.fetch_add(1, Ordering::Relaxed);
            let Some(item) = items.get(index) else { break };
            let _ = results[index].set(run(item));
        }
    };
    std::thread::scope(|scope| {
        for _ in 0..threads {
            std::thread::Builder::new()
                .name("office".into())
                .stack_size(STACK_BYTES)
                .spawn_scoped(scope, work)
                .expect("the system can start a thread");
        }
    });
    let results = results.into_iter().map(OnceLock::into_inner);
    results
        .map(|r| r.expect("every item was given out"))
        .collect()
}

/// The same for items that change.
pub fn map_mut<T: Send, R: Send + Sync>(
    items: &mut [T],
    run: impl Fn(&mut T) -> R + Sync,
) -> Vec<R> {
    let items: Vec<Mutex<&mut T>> = items.iter_mut().map(Mutex::new).collect();
    // Each item is given out once, so nothing waits here.
    map(&items, |item| {
        run(&mut item.lock().expect("no other thread has it"))
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn results_keep_the_order_of_the_items() {
        let items: Vec<u64> = (0..5000).collect();
        let doubled = super::map(&items, |i| i * 2);
        assert!(doubled.iter().zip(&items).all(|(d, i)| *d == i * 2));
        assert_eq!(super::map(&[7], |i| i + 1), [8]);
    }
}
