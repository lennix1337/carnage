//! Shared kernel of the Rust rivals: the mixing step, the checksum fold, the clocks and the
//! nearest-rank percentile, identical to the Blood, Go and C copies, plus the fork-join pool the
//! `std` flavor uses where the `rt` flavor uses Rayon or Tokio tasks.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock};
use std::thread::JoinHandle;
use std::time::Instant;

/// Print an error to stderr and exit non-zero without panicking.
pub fn exit_err(code: i32, msg: &str) -> ! {
    eprintln!("scheduler-eval: {msg}");
    std::process::exit(code);
}

/// Print a tagged error to stderr and exit non-zero without allocating a formatted `String`.
pub fn exit_tagged(code: i32, tag: &str, msg: &str) -> ! {
    eprintln!("scheduler-eval: {tag}: {msg}");
    std::process::exit(code);
}

/// Acquire a mutex without panicking on poison.
pub fn lock_unpoisoned<T>(mu: &Mutex<T>) -> MutexGuard<'_, T> {
    mu.lock().unwrap_or_else(|e| e.into_inner())
}

/// 128-byte aligned atomic slot to prevent Apple Silicon L2 false sharing (Claim 03).
#[repr(align(128))]
#[derive(Default)]
pub struct PaddedU64(pub AtomicU64);

/// splitmix64 finalizer: every workload's unit of CPU work and of checksum folding.
pub fn mix(x: u64) -> u64 {
    let x = x.wrapping_add(0x9e3779b97f4a7c15);
    let x = (x ^ (x >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
    let x = (x ^ (x >> 27)).wrapping_mul(0x94d049bb133111eb);
    x ^ (x >> 31)
}

/// `steps` sequentially dependent mixing steps: no closed form, no vector form.
pub fn spin(seed: u64, steps: u64) -> u64 {
    let mut x = seed;
    for i in 0..steps {
        x = mix(x ^ i);
    }
    x
}

pub fn fold(acc: u64, v: u64) -> u64 {
    mix(acc ^ v)
}

pub fn now_ns() -> u64 {
    static EPOCH: OnceLock<Instant> = OnceLock::new();
    EPOCH.get_or_init(Instant::now).elapsed().as_nanos() as u64
}

/// `struct timespec` on the 64-bit Linux and macOS targets this suite builds for.
#[repr(C)]
struct Timespec {
    sec: i64,
    nsec: i64,
}

extern "C" {
    fn clock_gettime(clock: i32, ts: *mut Timespec) -> i32;
}

/// `CLOCK_PROCESS_CPUTIME_ID`: 2 on Linux, 12 on Darwin.
const CPU_CLOCK: i32 = if cfg!(target_os = "linux") { 2 } else { 12 };

fn parse_timespec_ns(rc: i32, sec: i64, nsec: i64) -> Result<u64, String> {
    if rc != 0 {
        return Err(format!(
            "clock_gettime(CLOCK_PROCESS_CPUTIME_ID) failed with rc={rc}"
        ));
    }
    if sec < 0 || !(0..1_000_000_000).contains(&nsec) {
        return Err(format!(
            "clock_gettime(CLOCK_PROCESS_CPUTIME_ID) returned invalid timespec: sec={sec} nsec={nsec}"
        ));
    }
    let sec_ns = (sec as u64)
        .checked_mul(1_000_000_000)
        .ok_or_else(|| format!("clock_gettime overflow: sec={sec}"))?;
    sec_ns
        .checked_add(nsec as u64)
        .ok_or_else(|| format!("clock_gettime overflow: sec={sec} nsec={nsec}"))
}

/// CPU time every thread of this process has used so far, user and system.
pub fn cpu_ns() -> Result<u64, String> {
    let mut ts = Timespec { sec: 0, nsec: 0 };
    // SAFETY: `ts` is a live, correctly laid out `struct timespec` for the call to fill.
    let rc = unsafe { clock_gettime(CPU_CLOCK, &mut ts) };
    parse_timespec_ns(rc, ts.sec, ts.nsec)
}

/// Where a measured region began, in monotonic and process CPU time.
pub struct Region {
    pub wall: u64,
    pub cpu: u64,
    setup: u64,
}

/// How long a region took. `setup` is the part spent building the scheduler, 0 without one.
pub struct Took {
    pub wall: u64,
    pub cpu: u64,
    pub setup: u64,
}

impl Region {
    pub fn try_begin() -> Result<Region, String> {
        let cpu = cpu_ns()?;
        Ok(Region {
            wall: now_ns(),
            cpu,
            setup: 0,
        })
    }

    pub fn begin() -> Region {
        match Self::try_begin() {
            Ok(r) => r,
            Err(err) => exit_err(1, &err),
        }
    }

    /// The pool or runtime now exists: the time since `begin` is its setup.
    pub fn built(&mut self) {
        self.setup = now_ns() - self.wall;
    }

    pub fn try_end(&self) -> Result<Took, String> {
        let wall = now_ns() - self.wall;
        let cpu = cpu_ns()?;
        Ok(Took {
            wall,
            cpu: cpu.saturating_sub(self.cpu),
            setup: self.setup,
        })
    }

    pub fn end(&self) -> Took {
        match self.try_end() {
            Ok(t) => t,
            Err(err) => exit_err(1, &err),
        }
    }
}

impl Took {
    pub fn fields(&self) -> String {
        format!(
            "setup_ns={} elapsed_ns={} cpu_ns={}",
            self.setup, self.wall, self.cpu
        )
    }
}

/// Maximum supported thread count for CLI and `Pool::start`.
pub const MAX_THREADS: usize = 1024;

#[cfg(feature = "rt")]
pub fn try_tokio_runtime(threads: usize) -> Result<tokio::runtime::Runtime, String> {
    if threads == 0 || threads > MAX_THREADS {
        return Err(format!(
            "tokio runtime requires 1 <= threads <= {MAX_THREADS}, got {threads}"
        ));
    }
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(threads)
        .enable_time()
        .build()
        .map_err(|e| format!("failed to build tokio runtime ({threads} threads): {e}"))
}

#[cfg(feature = "rt")]
pub fn tokio_runtime(threads: usize) -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(threads)
        .enable_time()
        .build()
        .expect("tokio runtime")
}

/// Nearest-rank percentile of an ascending slice.
pub fn pct(sorted: &[u64], p: u64) -> u64 {
    if sorted.is_empty() {
        return 0;
    }
    let idx = (((sorted.len() as u64) * p + 99) / 100).saturating_sub(1) as usize;
    sorted.get(idx).copied().unwrap_or(0)
}

/// A commutative digest of values that arrive in scheduler order.
#[derive(Clone, Copy, Default)]
pub struct Tally {
    pub sum: u64,
    pub xor: u64,
    pub count: u64,
}

impl Tally {
    pub fn add(&mut self, v: u64) {
        self.sum = self.sum.wrapping_add(v);
        self.xor ^= mix(v);
        self.count += 1;
    }

    pub fn merge(&mut self, o: Tally) {
        self.sum = self.sum.wrapping_add(o.sum);
        self.xor ^= o.xor;
        self.count += o.count;
    }

    pub fn checksum(&self) -> u64 {
        mix(self.sum ^ mix(self.xor ^ self.count))
    }
}

#[derive(Clone, Copy, Default)]
pub struct Msg {
    pub a: u64,
    pub b: u64,
}

/// Where a pool job leaves its result (allocated once per task inside `Arc<Slot>`).
#[derive(Default)]
pub struct Slot {
    result: OnceLock<Result<u64, ()>>,
}

struct SlotGuard {
    slot: Arc<Slot>,
    pool_failed: Arc<AtomicBool>,
    completed: bool,
}

impl Drop for SlotGuard {
    fn drop(&mut self) {
        if !self.completed {
            // Publish failure flag BEFORE resolving the slot so any joining thread
            // that observes `Err(())` is guaranteed to see `has_failed() == true`.
            self.pool_failed.store(true, Ordering::Release);
            let _ = self.slot.result.set(Err(()));
        }
    }
}

type Job = Box<dyn FnOnce() + Send>;

#[derive(Default)]
struct Queue {
    jobs: VecDeque<Job>,
    stopping: bool,
}

#[repr(align(128))]
#[derive(Default)]
struct PaddedQueue(Mutex<Queue>);

#[repr(align(128))]
#[derive(Default)]
struct PaddedWorkers(Mutex<Vec<JoinHandle<()>>>);

/// The `std` flavor's fork-join pool: one locked LIFO queue, `threads - 1` workers, and a
/// `join` that runs queued jobs on the waiting thread instead of blocking it.
#[repr(align(128))]
pub struct Pool {
    queue: PaddedQueue,
    wake: Condvar,
    workers: PaddedWorkers,
    failed: Arc<AtomicBool>,
}

fn reserve_worker_handles(worker_count: usize) -> Result<Vec<JoinHandle<()>>, String> {
    let mut workers = Vec::new();
    workers
        .try_reserve_exact(worker_count)
        .map_err(|err| format!("Pool::start failed to reserve {worker_count} worker slots: {err}"))?;
    Ok(workers)
}

impl Pool {
    pub fn start(threads: usize) -> Result<Arc<Pool>, String> {
        if threads == 0 || threads > MAX_THREADS {
            return Err(format!(
                "Pool::start requires 1 <= threads <= {MAX_THREADS}, got {threads}"
            ));
        }
        let mut workers = reserve_worker_handles(threads - 1)?;
        let pool = Arc::new(Pool {
            queue: PaddedQueue::default(),
            wake: Condvar::new(),
            workers: PaddedWorkers::default(),
            failed: Arc::new(AtomicBool::new(false)),
        });
        for idx in 1..threads {
            let worker_pool = pool.clone();
            match std::thread::Builder::new()
                .stack_size(8 << 20)
                .spawn(move || worker_pool.work())
            {
                Ok(handle) => workers.push(handle),
                Err(err) => {
                    *lock_unpoisoned(&pool.workers.0) = workers;
                    let _ = pool.stop();
                    return Err(format!("Pool::start failed to spawn worker {idx}: {err}"));
                }
            }
        }
        *lock_unpoisoned(&pool.workers.0) = workers;
        Ok(pool)
    }

    #[cfg(test)]
    pub fn has_failed(&self) -> bool {
        self.failed.load(Ordering::Acquire)
    }

    fn next_job(&self) -> Option<Job> {
        let mut queue = lock_unpoisoned(&self.queue.0);
        loop {
            if let Some(job) = queue.jobs.pop_back() {
                return Some(job);
            }
            if queue.stopping {
                return None;
            }
            queue = self.wake.wait(queue).unwrap_or_else(|e| e.into_inner());
        }
    }

    fn work(&self) {
        while let Some(job) = self.next_job() {
            job();
        }
    }

    fn push_job(&self, job: Job) {
        lock_unpoisoned(&self.queue.0).jobs.push_back(job);
        self.wake.notify_one();
    }

    pub fn fork_boxed(&self, f: Box<dyn FnOnce() -> Result<u64, String> + Send>) -> Arc<Slot> {
        let slot = Arc::new(Slot::default());
        let out = slot.clone();
        let pool_failed = self.failed.clone();
        self.push_job(Box::new(move || {
            let mut guard = SlotGuard {
                slot: out,
                pool_failed,
                completed: false,
            };
            match std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)) {
                Ok(Ok(val)) => {
                    guard.completed = true;
                    let _ = guard.slot.result.set(Ok(val));
                }
                Ok(Err(_)) | Err(_) => {
                    guard.completed = true;
                    // Publish `pool.failed` with Release BEFORE publishing `slot.result`
                    // so a thread waking from `join()` with `Err` always sees `has_failed() == true`.
                    guard.pool_failed.store(true, Ordering::Release);
                    let _ = guard.slot.result.set(Err(()));
                }
            }
        }));
        slot
    }

    pub fn fork(&self, f: impl FnOnce() -> u64 + Send + 'static) -> Arc<Slot> {
        self.fork_boxed(Box::new(move || Ok(f())))
    }

    pub fn join(&self, slot: &Slot) -> Result<u64, String> {
        loop {
            match slot.result.get() {
                Some(Ok(val)) => return Ok(*val),
                Some(Err(())) => return Err("pool task failed or panicked".into()),
                None => {
                    let job = lock_unpoisoned(&self.queue.0).jobs.pop_back();
                    match job {
                        Some(job) => job(),
                        None => std::thread::yield_now(),
                    }
                }
            }
        }
    }

    /// Stops and joins the workers. The flag changes under the queue lock, so no worker can
    /// read it clear and then sleep through the wake.
    pub fn stop(&self) -> Result<(), String> {
        lock_unpoisoned(&self.queue.0).stopping = true;
        self.wake.notify_all();
        let handles: Vec<JoinHandle<()>> = lock_unpoisoned(&self.workers.0).drain(..).collect();
        let mut first_panic: Option<(usize, Box<dyn std::any::Any + Send>)> = None;
        for (idx, worker) in handles.into_iter().enumerate() {
            if let Err(payload) = worker.join() {
                if first_panic.is_none() {
                    first_panic = Some((idx, payload));
                }
            }
        }
        if let Some((idx, payload)) = first_panic {
            let msg = payload
                .downcast_ref::<&str>()
                .copied()
                .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
                .unwrap_or("panicked");
            return Err(format!("pool worker {idx} panicked: {msg}"));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn clock_gettime_rejects_nonzero_rc_and_invalid_timespec() {
        assert!(parse_timespec_ns(-1, 0, 0).is_err());
        assert!(parse_timespec_ns(1, 0, 0).is_err());
        assert!(parse_timespec_ns(0, -1, 0).is_err());
        assert!(parse_timespec_ns(0, 0, -1).is_err());
        assert!(parse_timespec_ns(0, 0, 1_000_000_000).is_err());
        assert!(parse_timespec_ns(0, i64::MAX, 0).is_err());
        assert_eq!(parse_timespec_ns(0, 2, 500).unwrap(), 2_000_000_500);
        assert!(cpu_ns().is_ok());
    }

    #[test]
    fn pool_start_rejects_zero_and_excessive_threads() {
        assert!(Pool::start(0).is_err());
        assert!(Pool::start(MAX_THREADS + 1).is_err());
        assert!(Pool::start(usize::MAX).is_err());
        assert!(reserve_worker_handles(usize::MAX).is_err());
    }

    #[test]
    fn pool_panicking_task_returns_error_without_deadlock_single_thread() {
        let pool = Pool::start(1).unwrap();
        let bad = pool.fork(|| -> u64 { panic!("boom single") });
        assert!(pool.join(&bad).is_err());
        assert!(pool.has_failed());
        assert!(pool.stop().is_ok());
    }

    #[test]
    fn pool_panicking_task_returns_error_without_deadlock_multi_thread() {
        let pool = Pool::start(4).unwrap();
        let good1 = pool.fork(|| 42u64);
        let bad = pool.fork(|| -> u64 { panic!("boom multi") });
        let good2 = pool.fork(|| 99u64);
        assert_eq!(pool.join(&good1).unwrap(), 42);
        assert!(pool.join(&bad).is_err());
        assert_eq!(pool.join(&good2).unwrap(), 99);
        assert!(pool.has_failed());
        assert!(pool.stop().is_ok());
    }

    #[test]
    fn pool_failure_flag_is_visible_immediately_after_join_err() {
        for iter in 0..200u64 {
            let pool = Pool::start(4).unwrap();
            let slot = if iter % 2 == 0 {
                pool.fork_boxed(Box::new(|| Err("task error".into())))
            } else {
                pool.fork(|| -> u64 { panic!("task panic") })
            };
            assert!(pool.join(&slot).is_err());
            assert!(
                pool.has_failed(),
                "has_failed() must be true immediately after join() observes Err (iter={iter})"
            );
            assert!(pool.stop().is_ok());
        }
    }

    proptest! {
        #[test]
        fn prop_tally_commutative_and_associative(xs in proptest::collection::vec(any::<u64>(), 0..64)) {
            let mut fwd = Tally::default();
            for &x in &xs {
                fwd.add(x);
            }
            let mut rev = Tally::default();
            for &x in xs.iter().rev() {
                rev.add(x);
            }
            prop_assert_eq!(fwd.checksum(), rev.checksum());
        }

        #[test]
        fn prop_pct_monotonic(mut xs in proptest::collection::vec(any::<u64>(), 1..64)) {
            xs.sort_unstable();
            prop_assert!(pct(&xs, 50) <= pct(&xs, 99));
            prop_assert!(pct(&xs, 99) <= *xs.last().unwrap());
        }
    }
}
