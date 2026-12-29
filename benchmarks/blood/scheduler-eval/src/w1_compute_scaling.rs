//! w1: parallel compute scaling. One task per item, forked in index order; results are folded
//! in index order.

use crate::common::{fold, spin, PaddedU64, Pool, Region, Took};
use std::sync::atomic::Ordering;

const ITEMS: u64 = 1024;
const SKEW_STEPS: u64 = 48;
/// The triangle's mean item, so both shapes total `ITEMS * BALANCED_STEPS` steps.
const BALANCED_STEPS: u64 = 24_552;

fn steps(skewed: bool, i: u64) -> u64 {
    if skewed {
        i * SKEW_STEPS
    } else {
        BALANCED_STEPS
    }
}

#[cfg(feature = "rt")]
fn rayon_run(threads: usize, skewed: bool) -> (u64, Took) {
    let mut region = Region::begin();
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(threads)
        .build()
        .expect("rayon pool");
    region.built();
    let out: Vec<PaddedU64> = (0..ITEMS).map(|_| PaddedU64::default()).collect();
    pool.scope(|s| {
        for (i, slot) in out.iter().enumerate() {
            let idx = i as u64;
            s.spawn(move |_| slot.0.store(spin(idx + 1, steps(skewed, idx)), Ordering::Relaxed));
        }
    });
    let acc = out
        .iter()
        .fold(0, |acc, v| fold(acc, v.0.load(Ordering::Relaxed)));
    (acc, region.end())
}

#[cfg(not(feature = "rt"))]
fn rayon_run(_: usize, _: bool) -> (u64, Took) {
    unreachable!()
}

fn std_run(threads: usize, skewed: bool) -> Result<(u64, Took), String> {
    let mut region = Region::try_begin()?;
    let pool = Pool::start(threads)?;
    region.built();
    let slots: Vec<_> = (0..ITEMS)
        .map(|i| pool.fork(move || spin(i + 1, steps(skewed, i))))
        .collect();
    let mut acc = 0u64;
    for slot in &slots {
        acc = fold(acc, pool.join(slot)?);
    }
    let took = region.try_end()?;
    pool.stop()?;
    Ok((acc, took))
}

pub fn run(rt: bool, threads: usize, skewed: bool) -> String {
    let (checksum, took) = if rt {
        rayon_run(threads, skewed)
    } else {
        match std_run(threads, skewed) {
            Ok(out) => out,
            Err(err) => crate::common::exit_err(1, &format!("w1: {err}")),
        }
    };
    format!(
        "{} tasks={ITEMS} steps={} checksum={checksum}",
        took.fields(),
        ITEMS * BALANCED_STEPS
    )
}
