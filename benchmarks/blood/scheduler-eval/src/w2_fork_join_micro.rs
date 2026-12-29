//! w2: recursive fork-join. A Fibonacci-shaped tree whose every internal node forks its deeper
//! child, runs the shallower one inline and joins: `fib(27) - 1` forks around tiny leaves.

use crate::common::{mix, spin, Pool, Region, Took};
use std::sync::Arc;

const DEPTH: u64 = 26;
const LEAF_STEPS: u64 = 8;
const FORKS: u64 = 196_417;

#[cfg(feature = "rt")]
fn rayon_tree(depth: u64, seed: u64) -> u64 {
    if depth < 2 {
        return spin(seed, LEAF_STEPS);
    }
    // `join` may run its first closure inline and offer the second to thieves, so the
    // shallower child goes first: the deeper one is the fork, as in every other language.
    let (right, left) = rayon::join(
        || rayon_tree(depth - 2, mix(seed ^ 1)),
        || rayon_tree(depth - 1, mix(seed)),
    );
    mix(left ^ mix(right ^ depth))
}

#[cfg(feature = "rt")]
fn rayon_run(threads: usize) -> (u64, Took) {
    let mut region = Region::begin();
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(threads)
        .build()
        .unwrap();
    region.built();
    let checksum = pool.install(|| rayon_tree(DEPTH, 1));
    (checksum, region.end())
}

#[cfg(not(feature = "rt"))]
fn rayon_run(_: usize) -> (u64, Took) {
    unreachable!()
}

fn std_tree(pool: &Arc<Pool>, depth: u64, seed: u64) -> Result<u64, String> {
    if depth < 2 {
        return Ok(spin(seed, LEAF_STEPS));
    }
    let child = pool.clone();
    let left = pool.fork_boxed(Box::new(move || std_tree(&child, depth - 1, mix(seed))));
    let right = std_tree(pool, depth - 2, mix(seed ^ 1))?;
    Ok(mix(pool.join(&left)? ^ mix(right ^ depth)))
}

fn std_run(threads: usize) -> Result<(u64, Took), String> {
    let mut region = Region::try_begin()?;
    let pool = Pool::start(threads)?;
    region.built();
    let checksum = std_tree(&pool, DEPTH, 1)?;
    let took = region.try_end()?;
    pool.stop()?;
    Ok((checksum, took))
}

pub fn run(rt: bool, threads: usize) -> String {
    let (checksum, took) = if rt {
        rayon_run(threads)
    } else {
        match std_run(threads) {
            Ok(out) => out,
            Err(err) => crate::common::exit_err(1, &format!("w2: {err}")),
        }
    };
    format!("{} tasks={FORKS} checksum={checksum}", took.fields())
}
