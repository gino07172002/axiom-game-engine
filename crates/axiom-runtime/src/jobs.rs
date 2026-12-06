//! Bounded background jobs for the editor/game main thread: cooperative cancellation,
//! countable progress (done / total), a watchdog deadline and a timed join on shutdown.
//! A worker that ignores cancellation is detached after a grace period, never awaited
//! forever (docs/lessons-editor-stalls.zh-TW.md).
use serde_json::{json, Value};
use std::{
    any::Any,
    sync::{
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering, Ordering::Relaxed},
        mpsc, Arc, OnceLock,
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};

/// Bounded multi-worker background reaper pool that drops detached `Job` receivers and surplus
/// GPU resources off the render thread so GPU driver destructors never stall interactive frames
/// and a single slow destructor never head-of-line blocks later retired pipelines or job results.
const DROP_WORKERS: usize = 3;
const DROP_QUEUE_CAP: usize = 64;
const MAX_OVERFLOW_DROP_WORKERS: usize = 4;

struct DropReaper {
    queue: std::sync::Mutex<std::collections::VecDeque<Box<dyn Any + Send>>>,
    ready: std::sync::Condvar,
    overflow_workers: Arc<AtomicUsize>,
}

static OFF_THREAD_DROP: OnceLock<Arc<DropReaper>> = OnceLock::new();

fn drop_reaper() -> &'static Arc<DropReaper> {
    OFF_THREAD_DROP.get_or_init(|| {
        let reaper = Arc::new(DropReaper {
            queue: std::sync::Mutex::new(std::collections::VecDeque::with_capacity(16)),
            ready: std::sync::Condvar::new(),
            overflow_workers: Arc::new(AtomicUsize::new(0)),
        });
        for _ in 0..DROP_WORKERS {
            let shared = Arc::clone(&reaper);
            let _ = std::thread::Builder::new()
                .name("axiom-gpu-drop".into())
                .spawn(move || loop {
                    let item = {
                        let Ok(mut q) = shared.queue.lock() else {
                            return;
                        };
                        while q.is_empty() {
                            let Ok(guard) = shared.ready.wait(q) else {
                                return;
                            };
                            q = guard;
                        }
                        q.pop_front()
                    };
                    drop(item);
                });
        }
        reaper
    })
}

/// Largest drop backlog seen (items queued at once). Above `DROP_QUEUE_CAP` only while every
/// reaper worker was behind or stuck inside a driver destructor.
static PEAK_DROP_BACKLOG: AtomicUsize = AtomicUsize::new(0);

/// Peak queued drops; `observe` reports it once it exceeded `DROP_QUEUE_CAP`.
pub(crate) fn drop_backlog_peak() -> Option<usize> {
    let peak = PEAK_DROP_BACKLOG.load(Relaxed);
    (peak > DROP_QUEUE_CAP).then_some(peak)
}

/// Moves `value` to the reaper pool. Never destroys (or leaks) it on the caller: the item is
/// always queued; past `DROP_QUEUE_CAP` a bounded overflow worker drains the queue (a failed
/// spawn leaves the item queued for the persistent workers). While every worker is stuck in a
/// driver the backlog grows (its GPU memory would be held by a stuck drop either way) and is
/// released when they recover, so a queued job result's live-worker guard is never lost.
pub(crate) fn drop_off_thread<T: Send + 'static>(value: T) {
    let reaper = drop_reaper();
    let boxed: Box<dyn Any + Send> = Box::new(value);
    let mut q = reaper
        .queue
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    q.push_back(boxed);
    let backlog = q.len();
    drop(q);
    PEAK_DROP_BACKLOG.fetch_max(backlog, Relaxed);
    reaper.ready.notify_one();
    if backlog <= DROP_QUEUE_CAP {
        return;
    }
    // Persistent workers are behind (busy or stalled): add a bounded overflow worker that
    // drains the queue and exits when it is empty.
    let Some(slot) = take_overflow_slot(reaper) else {
        return;
    };
    let shared = Arc::clone(reaper);
    // A failed spawn drops only the slot and the Arc; the item stays queued.
    let _ = std::thread::Builder::new()
        .name("axiom-gpu-drop".into())
        .spawn(move || {
            let mut slot = Some(slot);
            loop {
                while let Some(item) = shared.queue.lock().ok().and_then(|mut q| q.pop_front()) {
                    drop(item);
                }
                drop(slot.take());
                // A producer may have queued past the cap after the queue looked empty and
                // before this slot was released, seen every slot taken and spawned nothing:
                // re-check after releasing, and keep draining if a slot is free.
                let pending = shared.queue.lock().is_ok_and(|q| !q.is_empty());
                if !pending {
                    break;
                }
                match take_overflow_slot(&shared) {
                    Some(again) => slot = Some(again),
                    // Every slot is taken: those workers run this same re-check on exit.
                    None => break,
                }
            }
        });
}

/// One of the `MAX_OVERFLOW_DROP_WORKERS` overflow reaper slots, released on drop.
fn take_overflow_slot(reaper: &Arc<DropReaper>) -> Option<LiveWorkerGuard> {
    let mut cur = reaper.overflow_workers.load(Ordering::Acquire);
    while cur < MAX_OVERFLOW_DROP_WORKERS {
        match reaper.overflow_workers.compare_exchange_weak(
            cur,
            cur + 1,
            Ordering::AcqRel,
            Ordering::Acquire,
        ) {
            Ok(_) => return Some(LiveWorkerGuard(Arc::clone(&reaper.overflow_workers))),
            Err(observed) => cur = observed,
        }
    }
    None
}

/// RAII decrementer tracking physical live background GPU worker OS threads (held as the LAST
/// field of a worker's result struct so detached GPU resources finish dropping inside the driver
/// BEFORE the counter decrements to 0 and allows a replacement worker to spawn).
pub(crate) struct LiveWorkerGuard(pub(crate) Arc<AtomicUsize>);
impl Drop for LiveWorkerGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Release);
    }
}

/// Test-only deterministic destructor hook placed immediately ahead of [`LiveWorkerGuard`] in GPU
/// build result structs to prove driver cleanup completes strictly before the live-worker counter
/// decrements and off the render thread.
#[cfg(test)]
pub(crate) struct DropHook(std::sync::Mutex<Option<Box<dyn FnOnce() + Send>>>);
#[cfg(test)]
impl DropHook {
    pub(crate) fn new(f: impl FnOnce() + Send + 'static) -> Self {
        Self(std::sync::Mutex::new(Some(Box::new(f))))
    }
}
#[cfg(test)]
impl Drop for DropHook {
    fn drop(&mut self) {
        if let Some(f) = self.0.get_mut().ok().and_then(Option::take) {
            f();
        }
    }
}

/// Shared between the main thread and one worker.
#[derive(Default)]
pub struct Progress {
    done: AtomicU64,
    total: AtomicU64,
    cancel: AtomicBool,
}
impl Progress {
    pub fn set_total(&self, total: u64) {
        self.total.store(total, Relaxed);
    }
    pub fn set_done(&self, done: u64) {
        self.done.store(done, Relaxed);
    }
    pub fn done(&self) -> u64 {
        self.done.load(Relaxed)
    }
    pub fn total(&self) -> u64 {
        self.total.load(Relaxed)
    }
    pub fn cancel(&self) {
        self.cancel.store(true, Relaxed);
    }
    pub fn cancelled(&self) -> bool {
        self.cancel.load(Relaxed)
    }
}

/// Why a job stopped before finishing on its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stop {
    Cancelled,
    TimedOut,
}
impl Stop {
    pub fn name(self) -> &'static str {
        match self {
            Stop::Cancelled => "cancelled",
            Stop::TimedOut => "timed_out",
        }
    }
}

/// How a job ended, as seen by the main thread.
pub enum Outcome<T> {
    /// The worker returned. `stop` says whether cancellation or the watchdog asked it to.
    Done { value: T, stop: Option<Stop> },
    /// The worker did not answer a stop request within the grace period and was detached.
    Abandoned { stop: Stop },
}

/// After a stop request, how long `poll` waits for the worker before detaching it.
pub const STOP_GRACE: Duration = Duration::from_secs(5);

pub struct Job<T> {
    pub kind: &'static str,
    pub label: String,
    started: Instant,
    timeout: Duration,
    progress: Arc<Progress>,
    /// The worker's value and when it finished.
    result: mpsc::Receiver<(T, Instant)>,
    handle: Option<JoinHandle<()>>,
    stop: Option<(Stop, Instant)>,
}

impl<T: Send + 'static> Job<T> {
    /// Starts `work` on a named worker thread. `work` must check `Progress::cancelled`
    /// regularly and should report `set_total` / `set_done`.
    pub fn spawn(
        kind: &'static str,
        label: impl Into<String>,
        timeout: Duration,
        work: impl FnOnce(&Progress) -> T + Send + 'static,
    ) -> anyhow::Result<Self> {
        Self::spawn_holding(kind, label, timeout, None, work)
    }

    /// [`Self::spawn`] holding a live-worker slot until the worker thread is done with its
    /// result: released after the result was sent, or destroyed because the job was detached and
    /// nobody receives it (a failed spawn releases it at once). Only a [`LiveWorkerGuard`] (an
    /// atomic decrement) is accepted, so the release can never block the thread that joins the
    /// worker in `poll`.
    pub(crate) fn spawn_guarded(
        kind: &'static str,
        label: impl Into<String>,
        timeout: Duration,
        guard: LiveWorkerGuard,
        work: impl FnOnce(&Progress) -> T + Send + 'static,
    ) -> anyhow::Result<Self> {
        Self::spawn_holding(kind, label, timeout, Some(guard), work)
    }

    fn spawn_holding(
        kind: &'static str,
        label: impl Into<String>,
        timeout: Duration,
        guard: Option<LiveWorkerGuard>,
        work: impl FnOnce(&Progress) -> T + Send + 'static,
    ) -> anyhow::Result<Self> {
        let progress = Arc::new(Progress::default());
        let shared = progress.clone();
        let (sender, result) = mpsc::sync_channel(1);
        let handle = std::thread::Builder::new()
            .name(format!("axiom-job-{kind}"))
            .spawn(move || {
                let value = work(&shared);
                // A detached receiver makes `send` fail and destroy the value right here.
                let _ = sender.send((value, Instant::now()));
                drop(guard);
            })?;
        Ok(Self {
            kind,
            label: label.into(),
            started: Instant::now(),
            timeout,
            progress,
            result,
            handle: Some(handle),
            stop: None,
        })
    }
}

impl<T> Job<T> {
    pub fn elapsed(&self) -> Duration {
        self.started.elapsed()
    }

    /// Non-blocking; call once per frame. Enforces the watchdog deadline, also for a result
    /// already waiting: a worker that finished after its deadline is reported `TimedOut`
    /// (whenever it is polled); one that finished in time is not (however late the poll).
    pub fn poll(&mut self) -> Option<Outcome<T>> {
        self.poll_within(Duration::ZERO)
    }

    /// `poll` that waits at most `wait` for the result (bounded by the caller's frame
    /// budget; never an unbounded wait on the main thread). When `wait` spans past `self.timeout`,
    /// signals `Stop::TimedOut` right at `self.timeout` and continues waiting through `STOP_GRACE`
    /// (up to `wait`) so late-completing or cooperatively stopping workers deliver `Outcome::Done`.
    pub fn poll_within(&mut self, wait: Duration) -> Option<Outcome<T>> {
        let deadline = (!wait.is_zero()).then(|| Instant::now() + wait);
        loop {
            let received = match deadline {
                None => self.result.try_recv(),
                Some(limit) => {
                    let now = Instant::now();
                    let next_event = match self.stop {
                        None => self.started + self.timeout,
                        Some((_, at)) => at + STOP_GRACE,
                    };
                    let step_until = limit.min(next_event);
                    let slice = step_until.saturating_duration_since(now);
                    if slice.is_zero() {
                        self.result.try_recv()
                    } else {
                        self.result.recv_timeout(slice).map_err(|e| match e {
                            mpsc::RecvTimeoutError::Timeout => mpsc::TryRecvError::Empty,
                            mpsc::RecvTimeoutError::Disconnected => {
                                mpsc::TryRecvError::Disconnected
                            }
                        })
                    }
                }
            };
            match received {
                Ok((value, finished)) => {
                    if let Some(handle) = self.handle.take() {
                        // The worker has sent its result and is returning.
                        let _ = handle.join();
                    }
                    let late = finished.saturating_duration_since(self.started) >= self.timeout;
                    return Some(Outcome::Done {
                        value,
                        stop: self.stop.map(|(s, _)| s).or(late.then_some(Stop::TimedOut)),
                    });
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    // The worker panicked before sending.
                    self.handle.take();
                    return Some(Outcome::Abandoned {
                        stop: self.stop.map_or(Stop::Cancelled, |(s, _)| s),
                    });
                }
                Err(mpsc::TryRecvError::Empty) => {}
            }
            if self.stop.is_none() && self.started.elapsed() >= self.timeout {
                self.request_stop(Stop::TimedOut);
            }
            if let Some((stop, at)) = self.stop {
                if at.elapsed() >= STOP_GRACE {
                    // Never block the main thread on a worker stuck inside one step.
                    self.handle.take();
                    return Some(Outcome::Abandoned { stop });
                }
            }
            if deadline.is_none_or(|limit| Instant::now() >= limit) {
                return None;
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn is_worker_finished(&self) -> bool {
        self.handle.as_ref().is_none_or(|h| h.is_finished())
    }

    pub fn cancel(&mut self) {
        self.request_stop(Stop::Cancelled);
    }

    fn request_stop(&mut self, stop: Stop) {
        if self.stop.is_none() {
            self.stop = Some((stop, Instant::now()));
        }
        self.progress.cancel();
    }

    pub fn observation(&self) -> Value {
        json!({
            "kind":self.kind,
            "label":self.label,
            "state":self.stop.map_or("running", |(s, _)| if s == Stop::Cancelled {"cancelling"} else {"timing_out"}),
            "done":self.progress.done(),
            "total":self.progress.total(),
            "elapsed_ms":self.started.elapsed().as_millis() as u64,
            "timeout_ms":self.timeout.as_millis() as u64,
        })
    }

    /// Stops caring about the result without waiting: the worker finishes on its own and
    /// its result is dropped. For work that cannot be cancelled mid-way (e.g. a runtime
    /// build) and is superseded.
    pub fn detach(mut self) {
        self.request_stop(Stop::Cancelled);
        self.handle.take();
    }

    /// Like [`Self::detach`], and moves the job (including its `mpsc::Receiver`) onto the shared
    /// background drop reaper so a result already sitting in the channel (or sent right as the
    /// job detaches) never destroys GPU resources synchronously on the render thread.
    pub fn detach_off_thread(mut self)
    where
        T: Send + 'static,
    {
        self.request_stop(Stop::Cancelled);
        self.handle.take();
        drop_off_thread(self);
    }

    /// Shutdown for jobs whose result owns GPU resources: cancels, waits at most `limit` for
    /// the worker (like [`Self::shutdown`]), then moves the job, with any result already queued
    /// in its channel, onto the drop reaper so those destructors never run on the caller (the
    /// renderer's thread). Returns whether the worker was joined.
    pub fn shutdown_off_thread(mut self, limit: Duration) -> bool
    where
        T: Send + 'static,
    {
        let joined = self.shutdown(limit);
        if !joined {
            eprintln!(
                "job {} '{}' did not stop within {} ms; detached",
                self.kind,
                self.label,
                limit.as_millis()
            );
        }
        drop_off_thread(self);
        joined
    }

    pub fn progress(&self) -> (u64, u64) {
        (self.progress.done(), self.progress.total())
    }

    /// Cancels and waits at most `limit` for the worker. Returns whether it was joined;
    /// otherwise the thread is detached.
    pub fn shutdown(&mut self, limit: Duration) -> bool {
        self.request_stop(Stop::Cancelled);
        let Some(handle) = self.handle.take() else {
            return true;
        };
        let deadline = Instant::now() + limit;
        while !handle.is_finished() {
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        let _ = handle.join();
        true
    }
}

impl<T> Drop for Job<T> {
    fn drop(&mut self) {
        if self.handle.is_some() && !self.shutdown(Duration::from_secs(2)) {
            eprintln!(
                "job {} '{}' did not stop within 2 s; detached",
                self.kind, self.label
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wait<T>(job: &mut Job<T>) -> Outcome<T> {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            if let Some(outcome) = job.poll() {
                return outcome;
            }
            assert!(Instant::now() < deadline, "job never finished");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn cancel_stops_a_cooperative_worker_and_delivers_its_result() {
        let mut job = Job::spawn("test", "spin", Duration::from_secs(60), |p| {
            p.set_total(u64::MAX);
            let mut n = 0;
            while !p.cancelled() {
                n += 1;
                p.set_done(n);
            }
            n
        })
        .unwrap();
        while job.progress().0 == 0 {
            std::thread::yield_now();
        }
        assert!(job.poll().is_none());
        job.cancel();
        match wait(&mut job) {
            Outcome::Done { value, stop } => {
                assert!(value > 0);
                assert_eq!(stop, Some(Stop::Cancelled));
            }
            Outcome::Abandoned { .. } => panic!("cooperative worker was abandoned"),
        }
    }

    #[test]
    fn watchdog_times_out_a_long_worker() {
        let mut job = Job::spawn("test", "slow", Duration::from_millis(20), |p| {
            while !p.cancelled() {
                std::thread::sleep(Duration::from_millis(1));
            }
            "stopped"
        })
        .unwrap();
        match wait(&mut job) {
            Outcome::Done { value, stop } => {
                assert_eq!(value, "stopped");
                assert_eq!(stop, Some(Stop::TimedOut));
            }
            Outcome::Abandoned { .. } => panic!("cooperative worker was abandoned"),
        }
    }

    /// A result that arrived after the deadline but before the next poll is still a
    /// timeout: the queued value is not accepted as if the watchdog had not expired.
    #[test]
    fn a_result_finished_past_the_deadline_is_timed_out_even_when_already_queued() {
        let mut job = Job::spawn("test", "late", Duration::from_millis(20), |_| {
            // Ignores cancellation; nothing polls (so nothing asks it to stop) meanwhile.
            std::thread::sleep(Duration::from_millis(80));
            "late"
        })
        .unwrap();
        std::thread::sleep(Duration::from_millis(300));
        match job.poll() {
            Some(Outcome::Done { value, stop }) => {
                assert_eq!(value, "late");
                assert_eq!(stop, Some(Stop::TimedOut));
            }
            _ => panic!("expected the queued result"),
        }
        // Finished in time but polled late: not a timeout.
        let mut job = Job::spawn("test", "quick", Duration::from_secs(5), |_| "quick").unwrap();
        std::thread::sleep(Duration::from_millis(200));
        match wait(&mut job) {
            Outcome::Done { stop, .. } => assert_eq!(stop, None),
            Outcome::Abandoned { .. } => panic!("expected the result"),
        }
    }

    #[test]
    fn shutdown_does_not_wait_forever_for_an_uncooperative_worker() {
        let (release, gate) = mpsc::channel::<()>();
        let mut job = Job::spawn("test", "stuck", Duration::from_secs(60), move |_| {
            let _ = gate.recv_timeout(Duration::from_secs(30));
        })
        .unwrap();
        let started = Instant::now();
        assert!(!job.shutdown(Duration::from_millis(50)));
        assert!(started.elapsed() < Duration::from_secs(2));
        drop(release);
    }

    #[test]
    fn off_thread_drop_pool_does_not_head_of_line_block_and_bounds_queue() {
        let main_tid = std::thread::current().id();
        let (entered_tx, entered_rx) = mpsc::channel::<std::thread::ThreadId>();
        let (release_tx, release_rx) = mpsc::channel::<()>();
        // Stall one reaper worker inside a destructor hook.
        drop_off_thread(DropHook::new(move || {
            let _ = entered_tx.send(std::thread::current().id());
            let _ = release_rx.recv_timeout(Duration::from_secs(10));
        }));
        let blocked_tid = entered_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("first off-thread drop must start");
        assert_ne!(blocked_tid, main_tid);

        // A second item MUST drop immediately on another `axiom-gpu-drop` worker without waiting
        // behind the stalled destructor.
        let (second_tx, second_rx) = mpsc::channel::<(std::thread::ThreadId, String)>();
        drop_off_thread(DropHook::new(move || {
            let _ = second_tx.send((
                std::thread::current().id(),
                std::thread::current().name().unwrap_or("").to_owned(),
            ));
        }));
        let (second_tid, second_name) = second_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("second drop must not head-of-line block behind a stalled destructor");
        assert_ne!(second_tid, main_tid);
        assert_ne!(second_tid, blocked_tid);
        assert_eq!(second_name, "axiom-gpu-drop");

        let _ = release_tx.send(());
        let reaper = drop_reaper();
        assert!(
            reaper.queue.lock().unwrap().len() <= DROP_QUEUE_CAP,
            "drop queue length must stay bounded"
        );
    }

    #[test]
    fn shutdown_off_thread_drops_a_queued_result_on_the_reaper() {
        let main_tid = std::thread::current().id();
        let (drop_tx, drop_rx) = mpsc::channel::<(std::thread::ThreadId, String)>();
        let job = Job::spawn("test", "finished", Duration::from_secs(60), move |_| {
            DropHook::new(move || {
                let _ = drop_tx.send((
                    std::thread::current().id(),
                    std::thread::current().name().unwrap_or("").to_owned(),
                ));
            })
        })
        .unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while !job.is_worker_finished() {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(job.shutdown_off_thread(Duration::from_secs(2)));
        let (tid, name) = drop_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_ne!(tid, main_tid);
        assert_eq!(name, "axiom-gpu-drop");
    }

    #[test]
    fn spawn_guarded_releases_the_guard_after_a_detached_result_is_destroyed() {
        let live = Arc::new(AtomicUsize::new(1));
        let (seen_tx, seen_rx) = mpsc::channel::<usize>();
        let (go_tx, go_rx) = mpsc::channel::<()>();
        let counter = Arc::clone(&live);
        let job = Job::spawn_guarded(
            "test",
            "guarded",
            Duration::from_secs(60),
            LiveWorkerGuard(Arc::clone(&live)),
            move |_| {
                let _ = go_rx.recv_timeout(Duration::from_secs(10));
                // Reports the live count at the moment the undelivered result is destroyed.
                DropHook::new(move || {
                    let _ = seen_tx.send(counter.load(Ordering::Acquire));
                })
            },
        )
        .unwrap();
        job.detach();
        go_tx.send(()).unwrap();
        let at_destroy = seen_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(
            at_destroy, 1,
            "slot released before the result was destroyed"
        );
        let deadline = Instant::now() + Duration::from_secs(5);
        while live.load(Ordering::Acquire) != 0 {
            assert!(Instant::now() < deadline, "slot never released");
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}
