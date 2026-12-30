//! Loads several files at a time.
use anyhow::Result;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Mutex, OnceLock, PoisonError,
};

/// Each thread may hold the decoded pictures of one asset that no other shares.
const MAX_THREADS: usize = 4;

/// `load` of every one of `items`, on several threads. The results are in the order of the
/// items and end after the first failure, or some time after `full` says that it is enough:
/// what they hold are the first of the items, without a gap.
pub(crate) fn in_order<T: Sync, R: Send + Sync>(
    items: &[T],
    full: impl Fn() -> bool + Sync,
    load: impl Fn(&T) -> Result<R> + Sync,
) -> Vec<Result<R>> {
    let results: Vec<OnceLock<Result<R>>> = items.iter().map(|_| OnceLock::new()).collect();
    let failed = AtomicBool::new(false);
    let next = Mutex::new(0);
    crate::loading::expect(items.len());
    let work = || loop {
        let i = {
            let mut next = next.lock().unwrap_or_else(PoisonError::into_inner);
            if *next == items.len() || failed.load(Ordering::Relaxed) || full() {
                return;
            }
            *next += 1;
            *next - 1
        };
        let result = load(&items[i]);
        failed.fetch_or(result.is_err(), Ordering::Relaxed);
        let _ = results[i].set(result);
        crate::loading::finished();
    };
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get());
    let threads = threads.min(MAX_THREADS).min(items.len());
    std::thread::scope(|scope| {
        let others: Vec<_> = (1..threads).map(|_| scope.spawn(work)).collect();
        work();
        for other in others {
            if let Err(panic) = other.join() {
                // With its own message.
                std::panic::resume_unwind(panic);
            }
        }
    });
    let mut ended = false;
    let results = results.into_iter().map_while(OnceLock::into_inner);
    results
        .take_while(|result| !std::mem::replace(&mut ended, result.is_err()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;
    use std::time::Duration;

    #[test]
    fn results_are_in_order_and_end_with_the_first_failure() {
        let items: Vec<usize> = (0..64).collect();
        let all = in_order(&items, || false, |i| Ok(i * 2));
        let all: Vec<_> = all.into_iter().map(Result::unwrap).collect();
        assert_eq!(all, (0..64).map(|i| i * 2).collect::<Vec<_>>());
        assert!(in_order(&[], || false, |_: &usize| Ok(())).is_empty());
        for _ in 0..20 {
            // 11 fails at once, 9 later. Those after 11 wait for it and then take their time:
            // the thread of 11 can be stopped before its failure is known to the others.
            let loaded = AtomicUsize::new(0);
            let failing = AtomicBool::new(false);
            let some = in_order(
                &items,
                || false,
                |i| {
                    loaded.fetch_add(1, Ordering::Relaxed);
                    if *i > 11 {
                        while !failing.load(Ordering::Relaxed) {
                            std::thread::yield_now();
                        }
                    }
                    if *i == 9 || *i > 11 {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    failing.fetch_or(*i == 11, Ordering::Relaxed);
                    anyhow::ensure!(*i != 9 && *i != 11, "{i}");
                    Ok(*i)
                },
            );
            assert_eq!(some.len(), 10);
            assert_eq!(some[9].as_ref().unwrap_err().to_string(), "9");
            assert!(loaded.into_inner() < items.len());
        }
    }

    #[test]
    fn a_panic_keeps_its_message() {
        let here = std::thread::current().id();
        for elsewhere in [false, true] {
            if elsewhere && std::thread::available_parallelism().map_or(1, |n| n.get()) == 1 {
                continue;
            }
            let load = |i: &usize| {
                if elsewhere && std::thread::current().id() == here {
                    std::thread::sleep(std::time::Duration::from_millis(50));
                    return Ok(());
                }
                panic!("item {i}")
            };
            let all = std::panic::AssertUnwindSafe(|| in_order(&[7; 8], || false, load));
            let panic = std::panic::catch_unwind(all).unwrap_err();
            assert_eq!(panic.downcast_ref::<String>().unwrap(), "item 7");
        }
    }

    #[test]
    fn it_ends_when_it_is_full() {
        let items = [1usize; 200];
        let sum = AtomicUsize::new(0);
        let some = in_order(
            &items,
            || sum.load(Ordering::Relaxed) > 20,
            |i| Ok(sum.fetch_add(*i, Ordering::Relaxed)),
        );
        assert!(
            (21..=21 + MAX_THREADS).contains(&some.len()),
            "{}",
            some.len()
        );
    }
}
