//! How much of a world is loaded, for the loading picture only. A world that is built while
//! another one plays counts here too; nobody looks then.
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

static DONE: AtomicUsize = AtomicUsize::new(0);
static TOTAL: AtomicUsize = AtomicUsize::new(0);

/// Announces `n` more items to load.
pub(crate) fn expect(n: usize) {
    TOTAL.fetch_add(n, Relaxed);
}

pub(crate) fn finished() {
    DONE.fetch_add(1, Relaxed);
}

pub(crate) fn counts() -> (usize, usize) {
    (DONE.load(Relaxed), TOTAL.load(Relaxed))
}

pub(crate) fn reset() {
    DONE.store(0, Relaxed);
    TOTAL.store(0, Relaxed);
}
