# Claim 15: Chunked Branchless Early-Exit Scans Beat Scalar Early-Exit Loops by 3x–4x

- **Tier:** `fast` (VectorWare / Non-Simple Loop SIMD Floor)
- **Origin:** Non-simple early-exit loops (`find_byte`, JSON structural delimiter scanning `"`, `\`, `< 0x20`) in `#![forbid(unsafe_code)]` Rust
- **Status:** `claims_bench` tracks this claim programmatically as `15-early-exit-chunked-scan`.

## Hypothesis
Each iteration of a scalar early-exit search loop contains a speculative exit branch (`return Some(i)`). This branch prevents LLVM from auto-vectorizing the loop. Scanning 16-byte chunks with `as_chunks::<16>()` and a branchless chunk-hit mask (`any |= ...`) removes the per-byte branch. LLVM emits NEON vector comparisons and runs **3x–4x faster** with zero `unsafe` code.

## Before / After
```rust
// Before: early exit on every byte blocks LLVM auto-vectorization
for (i, &b) in data.iter().enumerate() {
    if b == b'"' || b == b'\\' || b < 0x20 { return Some(i); }
}

// After: 16-byte branchless mask check -> LLVM auto-vectorizes, zero `unsafe`
let (chunks, rem) = data.as_chunks::<16>();
for (ci, c) in chunks.iter().enumerate() {
    let mut any = 0u8;
    for &b in c { any |= u8::from(b == b'"') | u8::from(b == b'\\') | u8::from(b < 0x20); }
    if any != 0 {
        for (j, &b) in c.iter().enumerate() {
            if b == b'"' || b == b'\\' || b < 0x20 { return Some(ci * 16 + j); }
        }
    }
}
```

## Proof Method
1. The benchmark runs an early-exit single-byte scan on `16 MiB` with the match at the last byte.
2. The benchmark also runs an early-exit JSON delimiter scan (`"`, `\`, `< 0x20`) on `16 MiB` with the match at the last byte.
3. Both benchmarks compile in `#![forbid(unsafe_code)]` Rust.
4. Unit tests verify exact index parity across empty, head, chunk-boundary (`15`/`16`/`17`), tail, and not-found inputs.
5. The benchmark measures the millisecond speedup for both the single-byte scan and the 3-condition JSON delimiter scan.

## Falsification Condition (When This Claim Fails)
This claim fails if LLVM auto-vectorizes scalar early-exit loops natively. Specifically, the claim fails if `as_chunks::<16>()` measures less than 1.8x faster on both the single-byte and JSON delimiter scans.

## Reproduce
```bash
cargo run --release --bin claims_bench -- --filter 15-early-exit-chunked-scan
```
