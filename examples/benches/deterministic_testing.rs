//! Dedicated `divan` benchmarks for `scenarios/deterministic-testing/`:
//!   cargo bench -p blood-examples --bench deterministic_testing

use blood_examples::{airlock, concurrency, effects_and_simd, shrinking};
use divan::{Bencher, black_box};

fn main() {
    divan::main();
}

#[divan::bench]
fn airlock_bfs_model_check(bencher: Bencher) {
    bencher.bench_local(|| {
        let safe = airlock::explore(black_box(airlock::Airlock { interlock: true }));
        let broken = airlock::explore(black_box(airlock::Airlock { interlock: false }));
        (safe, broken)
    });
}

#[divan::bench]
fn vault_property_shrink(bencher: Bencher) {
    bencher.bench_local(|| {
        let shrunk = shrinking::find_and_shrink_counterexample(black_box(0xBEEF), black_box(2000));
        assert!(shrunk.is_some());
        shrunk
    });
}

#[divan::bench]
fn deterministic_concurrency_4(bencher: Bencher) {
    bencher.bench_local(|| {
        let a = concurrency::sync_all(black_box(&concurrency::EuDown));
        let b = concurrency::first_reply(black_box(&concurrency::Healthy));
        let c = concurrency::first_ok(black_box(&concurrency::EastDown));
        let d = concurrency::fetch_bounded(black_box(&concurrency::EastSlow));
        (a, b, c, d)
    });
}

#[divan::bench]
fn simfs_eio_injection(bencher: Bencher) {
    let clock = effects_and_simd::FixedClock(1_700_000_000);
    bencher.bench_local(|| {
        let mut fs = effects_and_simd::SimFs::default();
        fs.inject_eio_at(1);
        let res = effects_and_simd::save_note(&mut fs, &clock, black_box("note.txt"), black_box(b"hi"));
        assert!(res.is_err());
        res
    });
}
