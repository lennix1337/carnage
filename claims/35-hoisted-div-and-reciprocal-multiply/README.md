# Claim 35: Hoisted Tile Spans and Fixed-Point Reciprocal Multiply Beat Runtime Division in Nested Loops

- **Pack / Rule:** `fast` (`hot::div_in_nested_loop`)
- **Hardware scope:** `general` (portable across ARM64 Apple Silicon and x86_64)
- **Benchmark:** `cargo run --release --bin claims_bench -- --filter 35-hoisted-div-and-reciprocal-multiply`
- **Unit test:** `cargo test --bin claims_bench test_35_hoisted_div_and_reciprocal_matches_naive`

## Hypothesis

Runtime integer division (`x / w`, `sum / count`) inside a nested inner loop issues non-pipelined scalar `udiv` instructions and prevents LLVM auto-vectorization. Hoisting tile boundaries `[lo..hi)` outside the inner loop and replacing `/ denom` with a precomputed `u32` Granlund-Montgomery fixed-point reciprocal (`shift = 16 + d.ilog2()`, `recip = (1u32 << shift).div_ceil(d)`) removes every inner division, unlocks 32-wide safe NEON `mul.4s` + `ushr.4s` via `as_chunks::<32>()`, preserves bit-exact parity for all `n <= 32767` and `d in 1..=65535`, and delivers at least **2.5x** speedup (over **20x** on Apple M5 Ultra).

## Real-World Evidence (`spacetime`)

- `src/vision/metrics.rs::sharpness_grid`: Hoisting `tx = (x * 8) / w` into precomputed tile spans sped up the 4K tile sharpness pass **3.3x**.
- `src/fast_tiff.rs::downsample_rows_u8`: Replacing per-pixel `/ count` with a precomputed fixed-point reciprocal + 24-thread scaling cut 12K→2K downsample from `18.55 ms` to `8.61 ms` (**2.15x**, bit-exact checksum `1306434`).

## Before vs After

```rust
// BEFORE: two runtime integer divisions per pixel inside the nested loop
for y in 0..h {
    let ty = (y * tiles) / h;
    for x in 0..w {
        let tx = (x * tiles) / w;
        energy[ty * tiles + tx] += u64::from(cur.abs_diff(prev));
        out[y * w + x] = ((u32::from(cur) + half) / denom) as u16;
    }
}

// AFTER: hoisted tile spans + fixed-point reciprocal + safe as_chunks::<16>()
let recip = (1u64 << 32).div_ceil(d);
let x_bounds: Vec<usize> = (0..=tiles).map(|t| (t * w).div_ceil(tiles)).collect();
for tx in 0..tiles {
    for ((cc, pc), oc) in cur_c.iter().zip(prev_c).zip(out_c) {
        for j in 0..16 {
            lanes[j] += u32::from(cc[j].abs_diff(pc[j]));
            oc[j] = (((u64::from(cc[j]) + u64::from(half)) * recip) >> 32) as u16;
        }
    }
}
```

## Falsification Condition

Fails if `tile_energy_and_norm_hoisted` differs from `tile_energy_and_norm_naive` on any tile bucket or pixel, or if the measured speedup drops below `2.5x`.
