# Falsifiable Engineering Claims (`claims/`)

Every ratchet rule rests on a testable belief about compilers, hardware, or failure modes. Compilers improve, silicon changes, and beliefs expire.

This directory documents each claim alongside a programmatic proof benchmark ([claims_bench](../examples/src/bin/claims_bench/main.rs)) and an append-only time-series log ([history.jsonl](history.jsonl)). If any claim stops holding on a new `rustc` version or CPU, `claims_bench` exits non-zero, flags `FLIP!`, and names the exact falsified claim.

## Run & Track Over Time

```bash
# Run all 28 claims in release mode (exit 0 = all proven, non-zero = falsified):
cargo run --release --bin claims_bench

# Filter by hardware portability scope (`general`, `apple-silicon`, or `simd-and-gpu`):
cargo run --release --bin claims_bench -- --scope apple-silicon

# Run all claims, append to claims/history.jsonl, and sync the grouped tables below:
cargo run --release --bin claims_bench -- --record --update-readme

# Run a single claim or emit JSON:
cargo run --release --bin claims_bench -- --filter 03-apple-silicon-128b-padding --json
```

## Latest Measured Baseline

<!-- BENCH_TABLE_START -->
Host: **Apple M5 Ultra** (`macos/aarch64`, 30 cores (10S+20P), `128B` line, L1D `197.8 GB/s`, L2 `134.0 GB/s`, 1c-DRAM `64.3 GB/s`, all-CPU `453.3 GB/s`, Metal GPU `1063.2 GB/s`, 1c-copy `113.2 GiB/s`, clock `13.58 ns`, `rustc 1.101.0 (4fe83d837 2026-12-22)`, commit `bd0112f`).

### Probably General (Portable CPU, OS, and Compiler Laws)

Holds across Apple Silicon (`studio`), Zen 4 (`ser9`), and Windows amd64 (`rainbow`).

| Claim | Pack | Status | Before | After | Delta | Trend | Evidence |
|---|---|---|---:|---:|---:|---|---|
| [01-rmeta-concrete-inner](01-rmeta-concrete-inner/README.md) | `fast` | **PROVEN** | 272.09 ms | 45.48 ms | **5.98x** | `=` | gate: generic=Fallback, concrete=BodyOnly; 4-crate chain p50 272.09ms -> 45.48ms |
| [04-work-under-lock](04-work-under-lock/README.md) | `fast` | **PROVEN** | 50.81 ms | 18.48 ms | **2.75x** | `-25%` | 4 threads x 4000 items; exact map parity verified |
| [05-soa-vs-boxed-pointer-chase](05-soa-vs-boxed-pointer-chase/README.md) | `fast` | **PROVEN** | 2.08 ms | 0.05 ms | **39.46x** | `+56%` | 500000 rows (4 MiB L2); SoA=75.8 GB/s (57% of 134 GB/s L2 floor) |
| [06-zero-alloc-hot-loop](06-zero-alloc-hot-loop/README.md) | `fast` | **PROVEN** | 10.44 ms | 4.98 ms | **2.10x** | `+6%` | before allocated 200000 Strings (~6.7 MiB churn); after 0 reallocs (cap=64B) |
| [07-typed-result-vs-panic-poison](07-typed-result-vs-panic-poison/README.md) | `safe` | **PROVEN** | 21.33 us/err | 0.01 us/err | **4583.09x** | `=` | valid requests surviving 1 bad key: panic=0/100 (poisoned), typed=100/100 |
| [08-sans-io-deterministic-sim](08-sans-io-deterministic-sim/README.md) | `safe` | **PROVEN** | 254.96 us/op | 0.17 us/op | **1493.66x** | `=` | 300 atomic-write + rollback iterations; deterministic EIO verified |
| [09-refinement-niche-and-bounds](09-refinement-niche-and-bounds/README.md) | `safe` | **PROVEN** | 2.00 bytes | 1.00 bytes | **2.00x** | `=` | 255+1 wrap caught=true; 4M scan 1.10ms -> 0.18ms (6.16x) |
| [10-model-check-and-shrink](10-model-check-and-shrink/README.md) | `proven` | **PROVEN** | 12356.54 us | 1.27 us | **9692.36x** | `-25%` | interlock proved=true; buggy airlock=4 steps; vault shrunk=3 steps |
| [11-bounded-queue-backpressure](11-bounded-queue-backpressure/README.md) | `safe` | **PROVEN** | 6452.00 msgs | 65.00 msgs | **99.26x** | `+107%` | 20000 burst msgs: unbounded peaked at 6452 vs bounded <= 65 |
| [12-promise-cardinality-oom](12-promise-cardinality-oom/README.md) | `promises` | **PROVEN** | 50000.00 series | 6.00 series | **8333.33x** | `=` | 50000 events: 50000 -> 6 series; record time 5.03ms -> 0.021ms (235x) |
| [13-clock-syscall-in-hot-loop](13-clock-syscall-in-hot-loop/README.md) | `fast` | **PROVEN** | 14.49 ns/poll | 0.35 ns/poll | **41.44x** | `=` | 500000 empty polls; host Instant::now floor=13.58ns/call |
| [15-early-exit-chunked-scan](15-early-exit-chunked-scan/README.md) | `fast` | **PROVEN** | 5.30 ms | 0.39 ms | **13.59x** | `+285%` | 16MiB safe: byte 86.0 GB/s (64% L2 floor, 20.4x); JSON 43.0 GB/s (13.6x) |
| [16-fail-closed-gate-soundness](16-fail-closed-gate-soundness/README.md) | `safe` | **PROVEN** | 12.00 cases | 0.00 cases | **11.53x** | `=` | 12/12 soundness hazards failed closed (failed=[]); concrete isolated=true; gate=11.5us/check |
| [17-buffered-io-vs-syscall-storm](17-buffered-io-vs-syscall-storm/README.md) | `fast` | **PROVEN** | 29.29 ms | 0.30 ms | **98.49x** | `-20%` | 20000 x 24B records (~468 KiB); byte-identical output verified |
| [18-flat-vec-vs-jagged-vec-of-vec](18-flat-vec-vs-jagged-vec-of-vec/README.md) | `fast` | **PROVEN** | 16.57 ms | 1.55 ms | **10.68x** | `-6%` | 150000 rows build+4 scans+drop: 150k heap blocks vs 2 contiguous allocs; exact sum=5405706225000 |
| [19-coarse-chunks-vs-arc-clone-churn](19-coarse-chunks-vs-arc-clone-churn/README.md) | `fast` | **PROVEN** | 92.25 ms | 0.29 ms | **314.08x** | `=` | 4t x 2000000 items: 2M atomic refcount bounces vs 4; exact sum parity |
| [20-compact-enum-and-zero-copy-view](20-compact-enum-and-zero-copy-view/README.md) | `fast` | **PROVEN** | 30.16 ms | 2.61 ms | **11.55x** | `=` | enum size 264B -> 16B (16.5x smaller); 400k events x 10 scans |
| [21-sharded-reduction-vs-atomic-contention](21-sharded-reduction-vs-atomic-contention/README.md) | `fast` | **PROVEN** | 54.80 ms | 0.37 ms | **147.59x** | `+53%` | 8t x 4M events (32 hot buckets); exact 256-bin parity |
| [22-row-major-vs-strided-2d-walk](22-row-major-vs-strided-2d-walk/README.md) | `fast` | **PROVEN** | 14.99 ms | 0.21 ms | **70.96x** | `+35%` | 2048x2048 u32 grid (16 MiB): 79.4 GB/s (59% L2 floor); sum=149533545725952 |
| [23-presized-single-buf-vs-realloc-storm](23-presized-single-buf-vs-realloc-storm/README.md) | `fast` | **PROVEN** | 15.21 ms | 1.85 ms | **8.20x** | `-49%` | 180 tiles (~42.9 MiB, mirrors spacetime 50MP rake); byte-identical output |
| [24-inline-stack-buf-vs-tiny-heap-vec](24-inline-stack-buf-vs-tiny-heap-vec/README.md) | `fast` | **PROVEN** | 20.71 ms | 1.38 ms | **14.98x** | `+9%` | 1000000 batches of 1..=8 u64s: 1M malloc/free vs 0; exact sum=2250013500000 |
| [25-swar-bytes-vs-utf8-chars-scan](25-swar-bytes-vs-utf8-chars-scan/README.md) | `fast` | **PROVEN** | 8.03 ms | 0.24 ms | **33.93x** | `+77%` | 16 MiB ASCII: 70.9 GB/s (53% L2 floor); exact 349525 newlines (zero unsafe) |
| [26-fxhash-vs-siphash-internal-map](26-fxhash-vs-siphash-internal-map/README.md) | `fast` | **PROVEN** | 8.38 ms | 1.30 ms | **6.44x** | `+10%` | 1500000 lookups in 4096-key internal u64 table; exact sum=9211061328 |
| [28-bitmask-batched-channel-and-repr-c](28-bitmask-batched-channel-and-repr-c/README.md) | `fast` | **PROVEN** | 16.81 ms | 0.70 ms | **23.90x** | `+116%` | batch64 23.90x (16.8->0.7ms); &mask vs %var 4.16x (12.5->3.0ms); repr(C) 48B->32B |
| [29-bulk-le-copy-vs-byte-decode](29-bulk-le-copy-vs-byte-decode/README.md) | `fast` | **PROVEN** | 7.59 ms | 0.55 ms | **13.84x** | `+11%` | 32 MiB RAW decode: 116.6 GB/s traffic (96% copy floor); exact parity (zero unsafe) |
| [31-radix-sort-vs-comparison-sort](31-radix-sort-vs-comparison-sort/README.md) | `fast` | **PROVEN** | 8.92 ms | 2.09 ms | **4.26x** | `+68%` | 1M random u32 keys: O(N) 3-pass 11-bit fused-histogram radix vs O(N log N); exact parity |
| [33-swar-crlf-vs-windows-position](33-swar-crlf-vs-windows-position/README.md) | `fast` | **PROVEN** | 16.15 ms | 1.33 ms | **12.11x** | `-7%` | 4 x 16 MiB framing scan: 50.3 GB/s (38% L2 floor); exact offset parity (zero unsafe) |
| [34-cow-str-vs-unconditional-clone](34-cow-str-vs-unconditional-clone/README.md) | `fast` | **PROVEN** | 3.50 ms | 1.32 ms | **2.65x** | `=` | 250k strings (95% already clean): 250k allocs vs 12.5k; exact output parity |

### Specialized for Apple Silicon (`128 B` L2 Line, `16 KiB` Pages, Unified Memory / Metal)

Calibrated to Apple M-series coherence and unified memory ceilings (x86_64 uses `64 B` lines and separate PCIe GPU memory).

| Claim | Pack | Status | Before | After | Delta | Trend | Evidence |
|---|---|---|---:|---:|---:|---|---|
| [03-apple-silicon-128b-padding](03-apple-silicon-128b-padding/README.md) | `fast` | **PROVEN** | 63.31 ns/op | 1.75 ns/op | **36.21x** | `+37%` | 8t: 8B=63.31ns, x86-64B=8.49ns, 128B=1.75ns (64B/128B=4.85x on 128B L2) |
| [14-all-core-bandwidth-floor](14-all-core-bandwidth-floor/README.md) | `fast` | **PROVEN** | 64.30 GB/s | 1063.18 GB/s | **16.53x** | `+161%` | 1-core DRAM=64.3 GB/s vs 30-core dynamic-steal=453.3 GB/s (7.0x); Metal GPU shared=1063.2 GB/s (16.5x vs 1c) |
| [30-seqlock-vs-rwlock-mutex](30-seqlock-vs-rwlock-mutex/README.md) | `fast` | **PROVEN** | 243.04 ms | 0.35 ms | **690.88x** | `+40%` | 8t 32B snapshot: RwLock=243.0ms, Mutex=56.4ms, Seqlock=0.4ms (160.2x vs Mutex) |

### Specialized for Wide SIMD and GPU Warps (`NEON`, `ser9` AVX-512, VectorWare 32-Lane Warps)

Targets portable vector lane width and zero-panic codegen so one Rust loop saturates wide CPU SIMD and GPU warps.

| Claim | Pack | Status | Before | After | Delta | Trend | Evidence |
|---|---|---|---:|---:|---:|---|---|
| [02-chunked-simd-no-panic](02-chunked-simd-no-panic/README.md) | `fast` | **PROVEN** | 24.77 ms | 0.62 ms | **40.27x** | `+186%` | nm panic syms: 1->0; DP 101.6 GiB/s (90% copy floor); JSON 5.34ms->0.55ms (9.69x) |
| [27-fp-ilp-8way-vs-serial-sum](27-fp-ilp-8way-vs-serial-sum/README.md) | `fast` | **PROVEN** | 20.99 ms | 1.65 ms | **12.75x** | `+28%` | 16M f64s (128 MiB): 77.7 GB/s (121% 1c-DRAM floor); breaks FADD latency chain |
| [32-narrow-u16-vs-f64-bandwidth](32-narrow-u16-vs-f64-bandwidth/README.md) | `fast` | **PROVEN** | 7.22 ms | 0.85 ms | **8.48x** | `+202%` | 256 MiB f64 -> 64 MiB u16: 75.2 GB/s (92% floor); exact sum parity |
<!-- BENCH_TABLE_END -->

## Empirical Revisions Already Captured
1. **Claim 02 (`rustc 1.101.0`):** On trivial elementwise `max(a, b)`, LLVM already auto-vectorizes scalar loops after hoisting the bounds check (leaving 1 `panic_bounds_check` symbol). On non-simple loops — loop-carried Smith-Waterman DP and early-exit JSON delimiter scans — LLVM stalls on scalar code, while `as_chunks::<16>()` erases `panic_bounds_check` (`1 -> 0`) and delivers **3x–15x** safe SIMD speedups.
2. **Claim 03 (Apple M5 Ultra):** Two threads inside one core cluster see 64-byte L1D coherence. Eight threads spanning clusters hit 128-byte L2 coherence where x86 `64B` padding stalls **2x–4x** behind `128B`, and unpadded `8B` stalls **30x+**.
3. **Claim 05 (Apple M5 Ultra):** A single floating-point accumulator capped SoA at `14.6 GiB/s` (Layer 4 `fadd` latency bound). Unrolling into 4 independent accumulators (`as_chunks::<4>()`) breaks the dependency chain and lifts SoA toward the host memory-bandwidth floor.
4. **Claim 14 (Apple M5 Ultra):** One CPU core caps at `~66–100 GB/s` (~6–8% of total DRAM). Sharding across all 30 cores with first-touch allocation reaches `~800 GB/s` (~12x), while saturating the full `> 1 TB/s` (~1.2 TB/s) DRAM ceiling requires GPU/Metal compute alongside unified memory.
5. **Falsified on Apple M5 Ultra (Not Claimed):**
   - Branching linear scan over a slice at `N = 16` did not reliably beat `HashMap` (`0.71x–1.23x`).
   - Eytzinger BFS layout was slower than standard `partition_point` at 256 KiB (`0.80x–0.94x`).
   - `std::sync::RwLock` was **3.1x–3.8x slower** than `std::sync::Mutex` on short 99%-read critical sections (reader-count atomic ping-pong on 128 B L2); use a Seqlock (Claim 30) for small `Copy` snapshots or `Mutex` otherwise.
   - `#[cold] #[inline(never)]` slow-path extraction measured `0.97x–0.98x` (LLVM 21 already outlines cold paths on M5 Ultra).
