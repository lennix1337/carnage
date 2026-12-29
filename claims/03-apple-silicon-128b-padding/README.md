# Claim 03: Apple Silicon Needs 128-Byte Padding to Eliminate Atomic False Sharing

- **Tier:** `fast` (Apple Silicon Physics Floor)
- **Rule:** `hot <file>::<item>::unpadded_shared_atomic` and `hot <file>::<fn>::unaligned_atomic_array`
- **Origin:** Apple M-series 128-byte cache-line physics (`make-it-better` Layer 5)
- **Status:** Tracked programmatically in `claims_bench` (`03-apple-silicon-128b-padding`)

## Hypothesis
Threads incrementing adjacent `AtomicU64` counters suffer severe cache-line bouncing. On Apple Silicon (`hw.cachelinesize = 128`), 2 threads within one cluster see 64-byte L1D coherence, whereas 8+ threads spanning core clusters hit 128-byte L2 coherence where x86 64-byte padding stalls ~3x behind `#[repr(align(128))]`.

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
1. Spawns `min(8, cores)` OS threads performing 12,000,000 `fetch_add(1, Relaxed)` operations each on:
   - Unpadded (`8B` stride)
   - 64-byte aligned (`64B` stride, x86 assumption)
   - 128-byte aligned (`128B` stride, Apple Silicon L2 line)
2. Verifies exact final sums per counter and measures ns/op for all three layouts.

## Falsification Condition (When This Stops Holding)
This claim fails on 128-byte cache-line hardware if `128B` is not at least 2x faster than unpadded (`8B`), or if future hardware coherence eliminates false-sharing latency between adjacent lines. On 64-byte x86 CPUs, `64B` is expected to match `128B`.

## Reproduce
```bash
cargo run --release --bin claims_bench -- --filter 03-apple-silicon-128b-padding
```
