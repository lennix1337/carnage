//! SOTA Rust microbenchmarks using `divan` (`cargo bench -p blood-examples`).

use blood_examples::{airlock, concurrency, derive_soa, effects_and_simd, shrinking};
use divan::{Bencher, black_box};

fn main() {
    divan::main();
}

#[divan::bench]
fn simd_50mb_scan(bencher: Bencher) {
    let mut buf = vec![b'a'; 50 * 1024 * 1024];
    buf[50 * 1024 * 1024 - 1] = b'Z';
    bencher
        .counter(divan::counter::BytesCount::of_slice(&buf))
        .bench_local(|| {
            let found = effects_and_simd::has_byte(black_box(&buf), black_box(b'Z'));
            assert!(found);
            found
        });
}

#[divan::bench]
fn soa_1m_star_pack(bencher: Bencher) {
    let rows: Vec<derive_soa::Star> = (0..1_000_000u32)
        .map(|i| derive_soa::Star {
            x: (i & 0xff) as u8,
            y: ((i >> 8) & 0xff) as u8,
        })
        .collect();
    bencher
        .counter(divan::counter::ItemsCount::new(rows.len()))
        .bench_local(|| {
            let soa = derive_soa::pack(black_box(&rows));
            assert_eq!(soa.x().len(), rows.len());
            soa
        });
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
