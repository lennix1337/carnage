# Claim 03: Apple Silicon Needs 128-Byte Padding to Eliminate Atomic False Sharing

- **Tier:** `fast` (Apple Silicon Physics Floor)
- **Rule:** `hot <file>::<item>::unpadded_shared_atomic` and `hot <file>::<fn>::unaligned_atomic_array`
- **Origin:** Apple M-series 128-byte cache-line physics (`make-it-better` Layer 5)
- **Status:** `claims_bench` verifies `03-apple-silicon-128b-padding`.

## Hypothesis
Threads that increment adjacent `AtomicU64` counters cause repeated cache-line transfers.
On Apple Silicon (`hw.cachelinesize = 128`), 2 threads in one core cluster share 64-byte L1D coherence.
When 8+ threads span multiple core clusters, the CPU enforces 128-byte L2 coherence.
Under L2 coherence, x86 64-byte padding stalls at ~3x the latency of `#[repr(align(128))]`.

## Before / After
```rust
// Before (8B apart or x86 64B align): both atomics bounce on one 128B Apple Silicon line
#[repr(C)]
struct Unpadded { a: AtomicU64, b: AtomicU64 }

// After (128B align): each atomic owns a distinct Apple Silicon cache line
#[repr(align(128))]
struct Padded128(AtomicU64);
struct Separated { a: Padded128, b: Padded128 }
```

## Proof Method
1. The benchmark spawns `min(8, cores)` OS threads that each execute 12,000,000 `fetch_add(1, Relaxed)` operations.
2. Each run tests three memory layouts:
   - The unpadded layout (`8B` stride).
   - The 64-byte aligned layout (`64B` stride, x86 assumption).
   - The 128-byte aligned layout (`128B` stride, Apple Silicon L2 line).
3. The test verifies exact final sums for every counter and measures ns/op for all three layouts.

## Falsification Condition
This claim fails on 128-byte cache-line hardware if `128B` is less than 2x faster than unpadded (`8B`).
This claim also fails if future hardware coherence eliminates false-sharing latency between adjacent lines.
On 64-byte x86 CPUs, `64B` matches `128B`.

## Reproduce
```bash
cargo run --release --bin claims_bench -- --filter 03-apple-silicon-128b-padding
```
