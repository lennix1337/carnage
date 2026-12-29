//! w6: 64 tasks contend on one mutex around a tiny critical section. The guarded counter makes
//! the digest independent of which task wins each acquisition. Tokio tasks use Tokio's
//! task-parking mutex; the `std` flavor is 64 threads on `std::sync::Mutex`.

use crate::common::{mix, Region, Took};
use std::sync::Arc;

const TASKS: u64 = 64;
const ITERS: u64 = 20_000;

#[derive(Default)]
struct Counter {
    n: u64,
    acc: u64,
}

#[cfg(feature = "rt")]
fn tokio_run(threads: usize) -> Result<(u64, u64, Took), String> {
    let shared = Arc::new(tokio::sync::Mutex::new(Counter::default()));
    let mut region = Region::try_begin()?;
    let rt = crate::common::try_tokio_runtime(threads)?;
    region.built();
    rt.block_on(async {
        let jobs: Vec<_> = (0..TASKS)
            .map(|_| {
                let shared = shared.clone();
                tokio::spawn(async move {
                    for _ in 0..ITERS {
                        let mut c = shared.lock().await;
                        c.n += 1;
                        c.acc ^= mix(c.n);
                    }
                })
            })
            .collect();
        for (idx, job) in jobs.into_iter().enumerate() {
            job.await
                .map_err(|e| format!("w6 tokio task {idx} failed: {e}"))?;
        }
        Ok::<(), String>(())
    })?;
    let took = region.try_end()?;
    let c = shared.blocking_lock();
    let expected_ops = TASKS * ITERS;
    if c.n != expected_ops {
        return Err(format!("w6 ops mismatch: got {}, expected {expected_ops}", c.n));
    }
    Ok((c.n, mix(c.acc ^ c.n), took))
}

#[cfg(not(feature = "rt"))]
fn tokio_run(_: usize) -> Result<(u64, u64, Took), String> {
    Err("w6 rt flavor requires the `rt` feature".into())
}

fn std_run() -> Result<(u64, u64, Took), String> {
    let shared = Arc::new(std::sync::Mutex::new(Counter::default()));
    let region = Region::try_begin()?;
    let mut jobs = Vec::with_capacity(TASKS as usize);
    let mut spawn_err: Option<(u64, std::io::Error)> = None;
    for idx in 0..TASKS {
        let shared = shared.clone();
        match std::thread::Builder::new().spawn(move || {
            for _ in 0..ITERS {
                let mut c = crate::common::lock_unpoisoned(&shared);
                c.n += 1;
                c.acc ^= mix(c.n);
            }
        }) {
            Ok(handle) => jobs.push(handle),
            Err(err) => {
                spawn_err = Some((idx, err));
                break;
            }
        }
    }
    if let Some((idx, err)) = spawn_err {
        for handle in jobs {
            let _ = handle.join();
        }
        return Err(format!("w6 failed to spawn thread {idx}: {err}"));
    }
    let mut first_panic: Option<(usize, Box<dyn std::any::Any + Send>)> = None;
    for (idx, job) in jobs.into_iter().enumerate() {
        if let Err(payload) = job.join() {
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
        return Err(format!("w6 thread {idx} panicked: {msg}"));
    }
    let took = region.try_end()?;
    let c = crate::common::lock_unpoisoned(&shared);
    let expected_ops = TASKS * ITERS;
    if c.n != expected_ops {
        return Err(format!("w6 ops mismatch: got {}, expected {expected_ops}", c.n));
    }
    Ok((c.n, mix(c.acc ^ c.n), took))
}

pub fn run_checked(rt: bool, threads: usize) -> Result<String, String> {
    let (ops, checksum, took) = if rt {
        tokio_run(threads)?
    } else {
        std_run()?
    };
    let os_threads: u64 = if rt { threads as u64 } else { TASKS };
    Ok(format!(
        "{} os_threads={os_threads} tasks={TASKS} ops={ops} checksum={checksum}",
        took.fields()
    ))
}

pub fn run(rt: bool, threads: usize) -> String {
    match run_checked(rt, threads) {
        Ok(line) => line,
        Err(err) => crate::common::exit_err(1, &err),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn w6_std_reports_64_os_threads_and_pinned_checksum() {
        let out = run_checked(false, 8).unwrap();
        assert!(out.contains("os_threads=64"), "unexpected output: {out}");
        assert!(out.contains("tasks=64"), "unexpected output: {out}");
        assert!(out.contains("ops=1280000"), "unexpected output: {out}");
        assert!(
            out.contains("checksum=8019868315163855111"),
            "unexpected output: {out}"
        );
    }

    #[cfg(feature = "rt")]
    #[test]
    fn w6_rt_reports_worker_os_threads_and_pinned_checksum() {
        let out = run_checked(true, 4).unwrap();
        assert!(out.contains("os_threads=4"), "unexpected output: {out}");
        assert!(out.contains("tasks=64"), "unexpected output: {out}");
        assert!(out.contains("ops=1280000"), "unexpected output: {out}");
        assert!(
            out.contains("checksum=8019868315163855111"),
            "unexpected output: {out}"
        );
    }
}
