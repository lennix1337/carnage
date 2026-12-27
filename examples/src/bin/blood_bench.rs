use std::hint::black_box;
use std::time::Instant;

use blood_examples::{airlock, concurrency, derive_soa, effects_and_simd, shrinking};

fn main() {
    // 1. 50 MB NEON SIMD byte scan (worst-case needle at very end)
    let mut buf = vec![b'a'; 50 * 1024 * 1024];
    buf[50 * 1024 * 1024 - 1] = b'Z';
    let _ = effects_and_simd::has_byte(&buf, b'Z'); // warmup
    let t0 = Instant::now();
    let iters = 20;
    for _ in 0..iters {
        assert!(effects_and_simd::has_byte(black_box(&buf), black_box(b'Z')));
    }
    let simd_ms = t0.elapsed().as_secs_f64() * 1000.0 / f64::from(iters);
    let simd_gb_s = (50.0 / 1024.0) / (simd_ms / 1000.0);

    // 2. Exhaustive BFS model checker (airlock interlock: true + false)
    let t0 = Instant::now();
    for _ in 0..10_000 {
        black_box(airlock::explore(airlock::Airlock { interlock: true }));
        black_box(airlock::explore(airlock::Airlock { interlock: false }));
    }
    let airlock_us = t0.elapsed().as_secs_f64() * 1_000_000.0 / 20_000.0;

    // 3. Property test + minimal counterexample shrink (Vault)
    let t0 = Instant::now();
    for _ in 0..1_000 {
        black_box(shrinking::find_and_shrink_counterexample(0xBEEF, 2000));
    }
    let shrink_us = t0.elapsed().as_secs_f64() * 1_000_000.0 / 1_000.0;

    // 4. Deterministic structured concurrency (all 4 scenarios)
    let t0 = Instant::now();
    for _ in 0..100_000 {
        let _ = black_box(concurrency::sync_all(&concurrency::EuDown));
        let _ = black_box(concurrency::first_reply(&concurrency::Healthy));
        let _ = black_box(concurrency::first_ok(&concurrency::EastDown));
        let _ = black_box(concurrency::fetch_bounded(&concurrency::EastSlow));
    }
    let conc_ns = t0.elapsed().as_secs_f64() * 1e9 / 100_000.0;

    // 5. SoA 1M-star column packing
    let stars: Vec<derive_soa::Star> = (0..1_000_000u32)
        .map(|i| derive_soa::Star {
            x: (i & 0xff) as u8,
            y: ((i >> 8) & 0xff) as u8,
        })
        .collect();
    let t0 = Instant::now();
    let soa = derive_soa::pack(black_box(&stars));
    let soa_ms = t0.elapsed().as_secs_f64() * 1000.0;
    black_box(&soa);

    println!("simd_50mb_ms={simd_ms:.3} throughput_gb_s={simd_gb_s:.2}");
    println!("airlock_model_check_us={airlock_us:.3}");
    println!("property_shrink_us={shrink_us:.3}");
    println!("concurrency_4_scenarios_ns={conc_ns:.1}");
    println!("soa_1m_pack_ms={soa_ms:.3}");
}
