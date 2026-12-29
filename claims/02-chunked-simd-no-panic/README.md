# Claim 02: Chunked and Striped Kernels Erase Panic Symbols and Vectorize Complex Loops

- **Tier:** `fast` (VectorWare Hardware Floor)
- **Origin:** VectorWare (*Beating CUDA with Ordinary Rust*)
- **Status:** `claims_bench` verifies `02-chunked-simd-no-panic`.

## Hypothesis
On simple elementwise loops (`out[i] = a[i].max(b[i])`), LLVM in `rustc 1.101.0` auto-vectorizes scalar CPU code after hoisting the bounds check.
However, LLVM still emits `core::panicking::panic_bounds_check` for that scalar loop.

LLVM fails to auto-vectorize scalar code on loop-carried recurrences (Smith-Waterman DP) and early-exit delimiter scans (JSON and HTTP parsing).
Structuring these loops with `as_chunks::<16>()` in `#![forbid(unsafe_code)]` Rust erases `panic_bounds_check` symbols (`1 -> 0`).
This chunked layout also achieves 3x to 15x SIMD speedups.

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
1. The benchmark compiles both DP kernels inside `#![forbid(unsafe_code)]` libraries with `rustc --emit=obj -C opt-level=3 -C codegen-units=1`.
2. The test inspects `nm -u` output for `panicking` symbols and requires `scalar >= 1` and `striped == 0`.
3. The benchmark runs a 16M-cell Smith-Waterman-style DP and verifies transposed parity.
4. The benchmark runs a 16 MiB early-exit JSON delimiter scan (`"`, `\`, and `< 0x20`).

## Falsification Condition
This claim fails if `dp_striped_16` emits any `panicking` symbol.
This claim also fails if striped DP is less than 5x faster than scalar DP.
This claim also fails if chunked JSON delimiter scanning is less than 2x faster than scalar early-exit scanning.

## Reproduce
```bash
cargo run --release --bin claims_bench -- --filter 02-chunked-simd-no-panic
```
