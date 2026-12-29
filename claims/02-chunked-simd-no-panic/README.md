# Claim 02: Chunked/Striped Kernels Erase Panic Symbols and Vectorize Non-Simple Loops

- **Tier:** `fast` (VectorWare Hardware Floor)
- **Origin:** VectorWare (*Beating CUDA with Ordinary Rust*)
- **Status:** Tracked programmatically in `claims_bench` (`02-chunked-simd-no-panic`)

## Hypothesis
On trivial elementwise loops (`out[i] = a[i].max(b[i])`), modern LLVM (`rustc 1.101.0`) already auto-vectorizes scalar CPU code after hoisting the bounds check — though it still emits `core::panicking::panic_bounds_check`.

On **non-simple** real-world loops where LLVM cannot auto-vectorize scalar code — loop-carried recurrences (Smith-Waterman DP) and early-exit delimiter scans (JSON/HTTP parsing) — structuring the loop with `as_chunks::<16>()` in `#![forbid(unsafe_code)]` Rust both **erases `panic_bounds_check` symbols (`1 -> 0`)** AND unlocks **3x–15x** SIMD speedups.

## Before / After
```rust
// Before: loop-carried recurrence + scalar indexing -> 1 panic symbol, scalar execution
for r in 0..16 {
    let mut h = 0u16;
    for c in 0..cols {
        let idx = r * cols + c;
        let score = if a[idx] == b[idx] { 3 } else { 0 };
        h = h.saturating_add(score).saturating_sub(1);
        out[idx] = h;
    }
}

// After: 16-lane striped `as_chunks::<16>()` -> 0 panic symbols, auto-vectorized NEON/SIMD
let mut h = [0u16; 16];
for ((ca, cb), co) in a.as_chunks::<16>().0.iter()
    .zip(b.as_chunks::<16>().0.iter())
    .zip(out.as_chunks_mut::<16>().0.iter_mut())
{
    for j in 0..16 {
        let score = if ca[j] == cb[j] { 3 } else { 0 };
        h[j] = h[j].saturating_add(score).saturating_sub(1);
        co[j] = h[j];
    }
}
```

## Proof Method
1. Compiles both DP kernels inside `#![forbid(unsafe_code)]` libraries with `rustc --emit=obj -C opt-level=3 -C codegen-units=1` and checks `nm -u` for `panicking` symbols (`scalar >= 1`, `striped == 0`).
2. Benchmarks 16M-cell Smith-Waterman-style DP (verifies transposed parity) and a 16 MiB early-exit JSON delimiter scan (`"` / `\` / `< 0x20`).

## Falsification Condition (When This Stops Holding)
This claim fails if `dp_striped_16` emits any `panicking` symbol, if striped DP drops below 5x faster than scalar DP, or if chunked JSON delimiter scanning drops below 2x faster than scalar early-exit scanning.

## Reproduce
```bash
cargo run --release --bin claims_bench -- --filter 02-chunked-simd-no-panic
```
