//! w8: fork flood. Two bursts of 50,000 tiny tasks, spawned in index order and folded in index
//! order, with 200 ms of idle between them so the second burst meets a parked scheduler.

use crate::common::{fold, spin, Pool, Region, Took};
use std::time::Duration;

const TASKS: u64 = 50_000;
const STEPS: u64 = 32;
const IDLE_NS: u64 = 200_000_000;

struct Flood {
    checksum: u64,
    burst1: Took,
    burst2: Took,
    /// Process CPU time spent across the idle gap, when the scheduler has nothing to run.
    idle_cpu: u64,
}

fn finish_flood(first: u64, second: u64, region_cpu: u64, resumed_cpu: u64, burst1: Took, burst2: Took) -> Flood {
    Flood {
        checksum: fold(fold(0, first), second),
        idle_cpu: resumed_cpu
            .saturating_sub(region_cpu)
            .saturating_sub(burst1.cpu),
        burst1,
        burst2,
    }
}

#[cfg(feature = "rt")]
fn tokio_burst(rt: &tokio::runtime::Runtime, base: u64) -> Result<u64, String> {
    let coord = rt.spawn(async move {
        let jobs: Vec<_> = (0..TASKS)
            .map(|i| tokio::spawn(async move { spin(base + i + 1, STEPS) }))
            .collect();
        let mut acc = 0u64;
        let mut completed = 0u64;
        for (idx, job) in jobs.into_iter().enumerate() {
            let v = job
                .await
                .map_err(|e| format!("w8 tokio task {idx} failed: {e}"))?;
            acc = fold(acc, v);
            completed += 1;
        }
        if completed != TASKS {
            return Err(format!(
                "w8 tokio completed {completed} tasks, expected {TASKS}"
            ));
        }
        Ok(acc)
    });
    rt.block_on(coord)
        .map_err(|e| format!("w8 tokio coordinator task failed: {e}"))?
}

#[cfg(feature = "rt")]
fn tokio_run(threads: usize) -> Result<Flood, String> {
    let mut region = Region::try_begin()?;
    let rt = crate::common::try_tokio_runtime(threads)?;
    region.built();
    let first = tokio_burst(&rt, 0)?;
    let burst1 = region.try_end()?;
    std::thread::sleep(Duration::from_nanos(IDLE_NS));
    let resumed = Region::try_begin()?;
    let second = tokio_burst(&rt, TASKS)?;
    let burst2 = resumed.try_end()?;
    drop(rt);
    Ok(finish_flood(
        first,
        second,
        region.cpu,
        resumed.cpu,
        burst1,
        burst2,
    ))
}

#[cfg(not(feature = "rt"))]
fn tokio_run(_: usize) -> Result<Flood, String> {
    Err("w8 rt flavor requires the `rt` feature".into())
}

fn std_burst(pool: &Pool, base: u64) -> Result<u64, String> {
    let slots: Vec<_> = (0..TASKS)
        .map(|i| pool.fork(move || spin(base + i + 1, STEPS)))
        .collect();
    let mut acc = 0u64;
    for slot in &slots {
        acc = fold(acc, pool.join(slot)?);
    }
    Ok(acc)
}

fn std_run(threads: usize) -> Result<Flood, String> {
    let mut region = Region::try_begin()?;
    let pool = Pool::start(threads)?;
    region.built();
    let first = std_burst(&pool, 0)?;
    let burst1 = region.try_end()?;
    std::thread::sleep(Duration::from_nanos(IDLE_NS));
    let resumed = Region::try_begin()?;
    let second = std_burst(&pool, TASKS)?;
    let burst2 = resumed.try_end()?;
    pool.stop()?;
    Ok(finish_flood(
        first,
        second,
        region.cpu,
        resumed.cpu,
        burst1,
        burst2,
    ))
}

pub fn run_checked(rt: bool, threads: usize) -> Result<String, String> {
    let f = if rt {
        tokio_run(threads)?
    } else {
        std_run(threads)?
    };
    Ok(format!(
        "setup_ns={} tasks={} elapsed_ns={} cpu_ns={} idle_cpu_ns={} burst1_ns={} burst2_ns={} checksum={}",
        f.burst1.setup,
        TASKS * 2,
        f.burst1.wall + f.burst2.wall,
        f.burst1.cpu + f.burst2.cpu,
        f.idle_cpu,
        f.burst1.wall,
        f.burst2.wall,
        f.checksum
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
    fn w8_std_rejects_zero_threads() {
        assert!(run_checked(false, 0).is_err());
    }
}
