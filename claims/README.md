# Falsifiable Engineering Claims (`claims/`)

Every ratchet rule encodes a testable belief about compilers, hardware, or failure modes. Compilers change. Hardware changes. Unverified beliefs expire.

This directory pairs each claim with a proof benchmark ([claims_bench](../examples/src/bin/claims_bench/main.rs)) and an append-only time-series log ([history.jsonl](history.jsonl)). When a claim fails on a new `rustc` version or CPU, `claims_bench` exits non-zero. It prints `FLIP!` and names the falsified claim.

## Run and Track Over Time

```bash
# Run all 35 claims in release mode (exit 0 = all proven, non-zero = falsified):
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
Host: **Apple M5 Ultra** (`macos/aarch64`, 30 cores (10S+20P), `128B` line, L1D `136.4 GB/s`, L2 `99.1 GB/s`, 1c-DRAM `68.6 GB/s`, all-CPU `277.2 GB/s`, Metal GPU `1048.4 GB/s`, 1c-copy `112.8 GiB/s`, clock `13.39 ns`, `rustc 1.101.0 (4fe83d837 2026-12-22)`, commit `cf81014`).

### Probably General (Portable CPU, OS, and Compiler Laws)

Holds across Apple Silicon (`studio`), Zen 4 (`ser9`), and Windows amd64 (`rainbow`).

| Claim | Pack | Status | Before | After | Delta | Trend | Evidence |
|---|---|---|---:|---:|---:|---|---|
| [01-rmeta-concrete-inner](01-rmeta-concrete-inner/README.md) | `fast` | **PROVEN** | 316.00 ms | 56.03 ms | **5.64x** | `=` | gate: generic=Fallback, concrete=BodyOnly; 4-crate chain p50 316.00ms -> 56.03ms |
| [04-work-under-lock](04-work-under-lock/README.md) | `fast` | **PROVEN** | 70.37 ms | 17.58 ms | **4.00x** | `-17%` | 4 threads x 2000 items; exact map parity verified |
| [05-soa-vs-boxed-pointer-chase](05-soa-vs-boxed-pointer-chase/README.md) | `fast` | **PROVEN** | 2.10 ms | 0.05 ms | **41.23x** | `=` | 500000 rows (4 MiB L2); SoA=78.5 GB/s (79% of 99 GB/s L2 floor) |
| [06-zero-alloc-hot-loop](06-zero-alloc-hot-loop/README.md) | `fast` | **PROVEN** | 14.75 ms | 6.78 ms | **2.18x** | `-7%` | before allocated 200000 Strings (~6.7 MiB churn); after 0 reallocs (cap=64B) |
| [07-typed-result-vs-panic-poison](07-typed-result-vs-panic-poison/README.md) | `safe` | **PROVEN** | 24.86 us/err | 0.01 us/err | **4087.17x** | `-15%` | valid requests surviving 1 bad key: panic=0/100 (poisoned), typed=100/100 |
| [08-sans-io-deterministic-sim](08-sans-io-deterministic-sim/README.md) | `safe` | **PROVEN** | 423.57 us/op | 0.18 us/op | **2353.15x** | `+42%` | 300 atomic-write + rollback iterations; deterministic EIO verified |
| [09-refinement-niche-and-bounds](09-refinement-niche-and-bounds/README.md) | `safe` | **PROVEN** | 2.00 bytes | 1.00 bytes | **2.00x** | `=` | 255+1 wrap caught=true; 4M scan 1.26ms -> 0.18ms (7.07x) |
| [10-model-check-and-shrink](10-model-check-and-shrink/README.md) | `proven` | **PROVEN** | 13787.04 us | 1.40 us | **9817.79x** | `=` | interlock proved=true; buggy airlock=4 steps; vault shrunk=3 steps |
| [11-bounded-queue-backpressure](11-bounded-queue-backpressure/README.md) | `safe` | **PROVEN** | 11394.00 msgs | 65.00 msgs | **175.29x** | `+9%` | 20000 burst msgs: unbounded peaked at 11394 vs bounded <= 65 |
| [12-promise-cardinality-oom](12-promise-cardinality-oom/README.md) | `promises` | **PROVEN** | 50000.00 series | 6.00 series | **8333.33x** | `=` | 50000 events: 50000 -> 6 series; record time 7.31ms -> 0.040ms (182x) |
| [13-clock-syscall-in-hot-loop](13-clock-syscall-in-hot-loop/README.md) | `fast` | **PROVEN** | 18.21 ns/poll | 0.39 ns/poll | **46.81x** | `-7%` | 500000 empty polls; host Instant::now floor=13.39ns/call |
| [15-early-exit-chunked-scan](15-early-exit-chunked-scan/README.md) | `fast` | **PROVEN** | 5.98 ms | 0.47 ms | **12.69x** | `-5%` | 16MiB safe: byte 88.5 GB/s (89% L2 floor, 23.9x); JSON 35.6 GB/s (12.7x) |
| [16-fail-closed-gate-soundness](16-fail-closed-gate-soundness/README.md) | `safe` | **PROVEN** | 12.00 cases | 0.00 cases | **19.34x** | `=` | 12/12 soundness hazards failed closed (failed=[]); concrete isolated=true; gate=19.3us/check |
| [17-buffered-io-vs-syscall-storm](17-buffered-io-vs-syscall-storm/README.md) | `fast` | **PROVEN** | 56.82 ms | 0.45 ms | **126.86x** | `-14%` | 20000 x 24B records (~468 KiB); byte-identical output verified |
| [18-flat-vec-vs-jagged-vec-of-vec](18-flat-vec-vs-jagged-vec-of-vec/README.md) | `fast` | **PROVEN** | 22.31 ms | 1.88 ms | **11.87x** | `-29%` | 150000 rows build+4 scans+drop: 150k heap blocks vs 2 contiguous allocs; exact sum=5405706225000 |
| [19-coarse-chunks-vs-arc-clone-churn](19-coarse-chunks-vs-arc-clone-churn/README.md) | `fast` | **PROVEN** | 60.17 ms | 0.28 ms | **213.16x** | `-36%` | 4t x 2000000 items: 2M atomic refcount bounces vs 4; exact sum parity |
| [20-compact-enum-and-zero-copy-view](20-compact-enum-and-zero-copy-view/README.md) | `fast` | **PROVEN** | 23.12 ms | 2.71 ms | **8.54x** | `-24%` | enum size 264B -> 16B (16.5x smaller); 400k events x 10 scans |
| [21-sharded-reduction-vs-atomic-contention](21-sharded-reduction-vs-atomic-contention/README.md) | `fast` | **PROVEN** | 48.27 ms | 0.40 ms | **120.24x** | `+34%` | 8t x 4M events (32 hot buckets); exact 256-bin parity |
| [22-row-major-vs-strided-2d-walk](22-row-major-vs-strided-2d-walk/README.md) | `fast` | **PROVEN** | 17.38 ms | 0.21 ms | **83.77x** | `+14%` | 2048x2048 u32 grid (16 MiB): 80.9 GB/s (82% L2 floor); sum=149533545725952 |
| [23-presized-single-buf-vs-realloc-storm](23-presized-single-buf-vs-realloc-storm/README.md) | `fast` | **PROVEN** | 13.31 ms | 0.79 ms | **16.93x** | `+32%` | 180 tiles (~42.9 MiB, mirrors spacetime 50MP rake); byte-identical output |
| [24-inline-stack-buf-vs-tiny-heap-vec](24-inline-stack-buf-vs-tiny-heap-vec/README.md) | `fast` | **PROVEN** | 28.47 ms | 1.67 ms | **17.09x** | `+46%` | 1000000 batches of 1..=8 u64s: 1M malloc/free vs 0; exact sum=2250013500000 |
| [25-swar-bytes-vs-utf8-chars-scan](25-swar-bytes-vs-utf8-chars-scan/README.md) | `fast` | **PROVEN** | 9.26 ms | 0.20 ms | **46.44x** | `+11%` | 16 MiB ASCII: 84.1 GB/s (85% L2 floor); exact 349525 newlines (zero unsafe) |
| [26-fxhash-vs-siphash-internal-map](26-fxhash-vs-siphash-internal-map/README.md) | `fast` | **PROVEN** | 13.87 ms | 1.94 ms | **7.15x** | `-38%` | 1500000 lookups in 4096-key internal u64 table; exact sum=9211061328 |
| [28-bitmask-batched-channel-and-repr-c](28-bitmask-batched-channel-and-repr-c/README.md) | `fast` | **PROVEN** | 14.60 ms | 0.51 ms | **28.58x** | `+261%` | batch64 28.58x (14.6->0.5ms); &mask vs %var 4.97x (15.1->3.0ms); repr(C) 48B->32B |
| [29-bulk-le-copy-vs-byte-decode](29-bulk-le-copy-vs-byte-decode/README.md) | `fast` | **PROVEN** | 9.56 ms | 0.55 ms | **17.35x** | `+13%` | 32 MiB RAW decode: 116.1 GB/s traffic (96% copy floor); exact parity (zero unsafe) |
| [31-radix-sort-vs-comparison-sort](31-radix-sort-vs-comparison-sort/README.md) | `fast` | **PROVEN** | 9.88 ms | 2.38 ms | **4.15x** | `=` | 1M random u32 keys: O(N) 3-pass 11-bit fused-histogram radix vs O(N log N); exact parity |
| [33-swar-crlf-vs-windows-position](33-swar-crlf-vs-windows-position/README.md) | `fast` | **PROVEN** | 18.69 ms | 0.89 ms | **20.97x** | `-15%` | 4 x 16 MiB framing scan: 75.3 GB/s (76% L2 floor); exact offset parity (zero unsafe) |
| [34-cow-str-vs-unconditional-clone](34-cow-str-vs-unconditional-clone/README.md) | `fast` | **PROVEN** | 3.69 ms | 1.35 ms | **2.74x** | `=` | 250k strings (95% already clean): 250k allocs vs 12.5k; exact output parity |
| [35-hoisted-div-and-reciprocal-multiply](35-hoisted-div-and-reciprocal-multiply/README.md) | `fast` | **PROVEN** | 4.09 ms | 0.27 ms | **15.22x** | `+188%` | 1920x1280 8x8 tile energy + norm (spacetime): 36.6 GB/s traffic via u32 NEON recip; bit-exact |

### Specialized for Apple Silicon (`128 B` L2 Line, `16 KiB` Pages, Unified Memory / Metal)

Calibrated to Apple M-series coherence and unified memory ceilings (x86_64 uses `64 B` lines and separate PCIe GPU memory).

| Claim | Pack | Status | Before | After | Delta | Trend | Evidence |
|---|---|---|---:|---:|---:|---|---|
| [03-apple-silicon-128b-padding](03-apple-silicon-128b-padding/README.md) | `fast` | **PROVEN** | 52.42 ns/op | 1.83 ns/op | **28.70x** | `-8%` | 8t: 8B=52.42ns, x86-64B=7.08ns, 128B=1.83ns (64B/128B=3.88x on 128B L2) |
| [14-all-core-bandwidth-floor](14-all-core-bandwidth-floor/README.md) | `fast` | **PROVEN** | 68.64 GB/s | 1048.43 GB/s | **15.27x** | `+13%` | 1-core DRAM=68.6 GB/s vs 30-core dynamic-steal=385.8 GB/s (5.6x); Metal GPU shared=1048.4 GB/s (15.3x vs 1c) |
| [30-seqlock-vs-rwlock-mutex](30-seqlock-vs-rwlock-mutex/README.md) | `fast` | **PROVEN** | 228.74 ms | 0.48 ms | **480.12x** | `+86%` | 8t 32B snapshot: RwLock=228.7ms, Mutex=49.6ms, Seqlock=0.5ms (104.1x vs Mutex) |

### Specialized for Wide SIMD and GPU Warps (`NEON`, `ser9` AVX-512, VectorWare 32-Lane Warps)

Targets portable vector lane width and zero-panic codegen so one Rust loop saturates wide CPU SIMD and GPU warps.

| Claim | Pack | Status | Before | After | Delta | Trend | Evidence |
|---|---|---|---:|---:|---:|---|---|
| [02-chunked-simd-no-panic](02-chunked-simd-no-panic/README.md) | `fast` | **PROVEN** | 27.31 ms | 0.81 ms | **33.76x** | `-15%` | nm panic syms: 1->0; DP 77.3 GiB/s (69% copy floor); JSON 7.71ms->0.52ms (14.76x) |
| [27-fp-ilp-8way-vs-serial-sum](27-fp-ilp-8way-vs-serial-sum/README.md) | `fast` | **PROVEN** | 12.17 ms | 1.84 ms | **6.60x** | `-54%` | 16M f64s (128 MiB): 69.4 GB/s (101% 1c-DRAM floor); breaks FADD latency chain |
| [32-narrow-u16-vs-f64-bandwidth](32-narrow-u16-vs-f64-bandwidth/README.md) | `fast` | **PROVEN** | 3.85 ms | 1.05 ms | **3.67x** | `-33%` | 256 MiB f64 -> 64 MiB u16: 60.9 GB/s (88% floor); exact sum parity |
<!-- BENCH_TABLE_END -->

## Empirical Revisions Already Captured

1. **Claim 02 (`rustc 1.101.0`):** On elementwise `max(a, b)`, LLVM auto-vectorizes a scalar loop after hoisting the bounds check. That scalar loop still retains 1 `panic_bounds_check` symbol. On loop-carried Smith-Waterman DP and early-exit JSON delimiter scans, LLVM emits scalar code. Using `as_chunks::<16>()` removes `panic_bounds_check` (`1 -> 0`) and achieves **3x–15x** safe SIMD speedups.
2. **Claim 03 (Apple M5 Ultra):** Two threads inside one core cluster share 64-byte L1D coherence. Eight threads across clusters hit 128-byte L2 coherence. On that L2 boundary, x86 `64B` padding runs **2x–4x** slower than `128B`, and unpadded `8B` runs **30x+** slower.
3. **Claim 05 (Apple M5 Ultra):** A single floating-point accumulator limited SoA to `14.6 GiB/s` because of the Layer 4 `fadd` latency chain. Unrolling into 4 independent accumulators (`as_chunks::<4>()`) breaks that chain and approaches the host memory-bandwidth floor.
4. **Claim 14 (Apple M5 Ultra):** One CPU core reaches `~64–89 GB/s`, which equals ~6–8% of total DRAM bandwidth. The `10 Super` cores reach `~85–89 GB/s` each, while the `20 Performance` cores reach `~60 GB/s` each. Sharding across all 30 cores with dynamic 4 MiB chunk stealing reaches `~453–486 GB/s`. Reaching the full `> 1 TB/s` DRAM ceiling (`1,033–1,063 GB/s`) requires Metal GPU `MTLResourceStorageModeShared` unified memory with zero PCIe copies.
5. **Lessons from Applying Claims to `spacetime` (Apple M5 Ultra, `rustc 1.101.0`):**
   - **Safe `as_chunks::<64>()` matches `unsafe` NEON and beats hand-written `u64` SWAR:** On byte and CRLF scans, `as_chunks::<64>()` with `hit |= u8::from(b == needle)` reaches `85–110 GB/s` with zero `unsafe`. That throughput matches hand-written NEON (`84 GB/s`) and beats 4-way `u64` SWAR (`54 GB/s`) by `1.6x–2.0x`.
   - **Register-spill trap on over-unrolled `f64` loops (`roi_blur_and_anisotropy`):** Manually unrolling 5 `[f64; 4]` accumulators with unsliced indexing increased runtime from `3.68 ms` to `6.02 ms` (`0.61x`). Pre-slicing exact row spans and summing row-local `f32` values into `f64` once per row reduced runtime to `2.61 ms` (`1.41x` faster than baseline).
   - **Heterogeneous `10S+20P` thread caps (`fast_tiff`):** Hardcoding `.clamp(1, 8)` worker threads leaves ~70% of 30-core Apple Silicon bandwidth idle. Scaling across all cores with dynamic chunk stealing eliminates that gap.
6. **Falsified on Apple M5 Ultra (Not Claimed):**
   - A branching linear scan over a slice at `N = 16` did not reliably beat `HashMap` (`0.71x–1.23x`).
   - An Eytzinger BFS layout ran slower than standard `partition_point` at 256 KiB (`0.80x–0.94x`).
   - `std::sync::RwLock` ran **3.1x–3.8x slower** than `std::sync::Mutex` on short 99%-read critical sections because reader-count atomics bounce on 128 B L2 lines. Use a Seqlock (Claim 30) for small `Copy` snapshots, or use `Mutex` for larger data.
   - Extracting a slow path with `#[cold] #[inline(never)]` measured `0.97x–0.98x` because LLVM 21 already outlines cold paths on M5 Ultra.
