# Claim 15: Chunked Branchless Early-Exit Scans Beat Scalar Early-Exit Loops by 3x–4x

- **Tier:** `fast` (VectorWare / Non-Simple Loop SIMD Floor)
- **Origin:** Non-simple early-exit loops (`find_byte`, JSON structural delimiter scanning `"`, `\`, `< 0x20`) in `#![forbid(unsafe_code)]` Rust
- **Status:** Tracked programmatically in `claims_bench` (`15-early-exit-chunked-scan`)

## Hypothesis
When a search loop returns early on the first matching byte (`if b == needle { return Some(i); }`), LLVM cannot auto-vectorize the scalar loop because each iteration has a speculative exit branch. Scanning 16-byte chunks via `as_chunks::<16>()` with a branchless chunk-hit mask (`any |= ...`) lets LLVM emit NEON vector comparisons and run **3x–4x faster** with zero `unsafe`.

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
1. Runs both an early-exit single-byte scan (`16 MiB`, match at last byte) and an early-exit JSON delimiter scan (`"` / `\` / `< 0x20`, `16 MiB`, match at last byte) in `#![forbid(unsafe_code)]` Rust.
2. Verifies exact index parity across empty, head, chunk-boundary (`15`/`16`/`17`), tail, and not-found inputs in unit tests.
3. Measures real millisecond speedup for both single-byte and 3-condition JSON delimiter scans.

## Falsification Condition (When This Stops Holding)
This claim fails if LLVM learns to auto-vectorize scalar early-exit loops natively so `as_chunks::<16>()` drops below 1.8x faster on both single-byte and JSON delimiter scans.

## Reproduce
```bash
cargo run --release --bin claims_bench -- --filter 15-early-exit-chunked-scan
```
