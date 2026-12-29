# Falsifiable Engineering Claims (`claims/`)

Every ratchet rule rests on a testable belief about compilers, hardware, or failure modes. Compilers improve, silicon changes, and beliefs expire.

This directory documents each claim alongside a programmatic proof benchmark ([claims_bench](../examples/src/bin/claims_bench/main.rs)) and an append-only time-series log ([history.jsonl](history.jsonl)). If any claim stops holding on a new `rustc` version or CPU, `claims_bench` exits non-zero, flags `FLIP!`, and names the exact falsified claim.

## Run & Track Over Time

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
Host: **Apple M5 Ultra** (`macos/aarch64`, 30 cores (10S+20P), `128B` line, L1D `196.7 GB/s`, L2 `135.4 GB/s`, 1c-DRAM `77.8 GB/s`, all-CPU `448.3 GB/s`, Metal GPU `1048.9 GB/s`, 1c-copy `108.2 GiB/s`, clock `13.43 ns`, `rustc 1.101.0 (4fe83d837 2026-12-22)`, commit `ec95a47`).

### Probably General (Portable CPU, OS, and Compiler Laws)

Holds across Apple Silicon (`studio`), Zen 4 (`ser9`), and Windows amd64 (`rainbow`).

| Claim | Pack | Status | Before | After | Delta | Trend | Evidence |
|---|---|---|---:|---:|---:|---|---|
| [01-rmeta-concrete-inner](01-rmeta-concrete-inner/README.md) | `fast` | **PROVEN** | 304.64 ms | 54.87 ms | **5.55x** | `-7%` | gate: generic=Fallback, concrete=BodyOnly; 4-crate chain p50 304.64ms -> 54.87ms |
| [04-work-under-lock](04-work-under-lock/README.md) | `fast` | **PROVEN** | 73.73 ms | 15.29 ms | **4.82x** | `+75%` | 4 threads x 2000 items; exact map parity verified |
| [05-soa-vs-boxed-pointer-chase](05-soa-vs-boxed-pointer-chase/README.md) | `fast` | **PROVEN** | 1.97 ms | 0.05 ms | **39.77x** | `=` | 500000 rows (4 MiB L2); SoA=80.6 GB/s (60% of 135 GB/s L2 floor) |
| [06-zero-alloc-hot-loop](06-zero-alloc-hot-loop/README.md) | `fast` | **PROVEN** | 11.71 ms | 5.01 ms | **2.34x** | `+11%` | before allocated 200000 Strings (~6.7 MiB churn); after 0 reallocs (cap=64B) |
| [07-typed-result-vs-panic-poison](07-typed-result-vs-panic-poison/README.md) | `safe` | **PROVEN** | 21.16 us/err | 0.00 us/err | **4782.75x** | `=` | valid requests surviving 1 bad key: panic=0/100 (poisoned), typed=100/100 |
| [08-sans-io-deterministic-sim](08-sans-io-deterministic-sim/README.md) | `safe` | **PROVEN** | 338.24 us/op | 0.20 us/op | **1658.93x** | `+11%` | 300 atomic-write + rollback iterations; deterministic EIO verified |
| [09-refinement-niche-and-bounds](09-refinement-niche-and-bounds/README.md) | `safe` | **PROVEN** | 2.00 bytes | 1.00 bytes | **2.00x** | `=` | 255+1 wrap caught=true; 4M scan 1.25ms -> 0.23ms (5.31x) |
| [10-model-check-and-shrink](10-model-check-and-shrink/README.md) | `proven` | **PROVEN** | 10608.75 us | 1.09 us | **9739.12x** | `=` | interlock proved=true; buggy airlock=4 steps; vault shrunk=3 steps |
| [11-bounded-queue-backpressure](11-bounded-queue-backpressure/README.md) | `safe` | **PROVEN** | 10501.00 msgs | 65.00 msgs | **161.55x** | `+63%` | 20000 burst msgs: unbounded peaked at 10501 vs bounded <= 65 |
| [12-promise-cardinality-oom](12-promise-cardinality-oom/README.md) | `promises` | **PROVEN** | 50000.00 series | 6.00 series | **8333.33x** | `=` | 50000 events: 50000 -> 6 series; record time 6.22ms -> 0.021ms (292x) |
| [13-clock-syscall-in-hot-loop](13-clock-syscall-in-hot-loop/README.md) | `fast` | **PROVEN** | 19.67 ns/poll | 0.39 ns/poll | **50.25x** | `+21%` | 500000 empty polls; host Instant::now floor=13.43ns/call |
| [15-early-exit-chunked-scan](15-early-exit-chunked-scan/README.md) | `fast` | **PROVEN** | 5.09 ms | 0.38 ms | **13.37x** | `=` | 16MiB safe: byte 84.7 GB/s (63% L2 floor, 19.8x); JSON 44.0 GB/s (13.4x) |
| [16-fail-closed-gate-soundness](16-fail-closed-gate-soundness/README.md) | `safe` | **PROVEN** | 12.00 cases | 0.00 cases | **19.64x** | `+70%` | 12/12 soundness hazards failed closed (failed=[]); concrete isolated=true; gate=19.6us/check |
| [17-buffered-io-vs-syscall-storm](17-buffered-io-vs-syscall-storm/README.md) | `fast` | **PROVEN** | 75.58 ms | 0.51 ms | **148.31x** | `+51%` | 20000 x 24B records (~468 KiB); byte-identical output verified |
| [18-flat-vec-vs-jagged-vec-of-vec](18-flat-vec-vs-jagged-vec-of-vec/README.md) | `fast` | **PROVEN** | 22.82 ms | 1.37 ms | **16.66x** | `+56%` | 150000 rows build+4 scans+drop: 150k heap blocks vs 2 contiguous allocs; exact sum=5405706225000 |
| [19-coarse-chunks-vs-arc-clone-churn](19-coarse-chunks-vs-arc-clone-churn/README.md) | `fast` | **PROVEN** | 62.46 ms | 0.19 ms | **332.47x** | `+6%` | 4t x 2000000 items: 2M atomic refcount bounces vs 4; exact sum parity |
| [20-compact-enum-and-zero-copy-view](20-compact-enum-and-zero-copy-view/README.md) | `fast` | **PROVEN** | 23.54 ms | 2.08 ms | **11.30x** | `=` | enum size 264B -> 16B (16.5x smaller); 400k events x 10 scans |
| [21-sharded-reduction-vs-atomic-contention](21-sharded-reduction-vs-atomic-contention/README.md) | `fast` | **PROVEN** | 48.47 ms | 0.54 ms | **89.46x** | `-39%` | 8t x 4M events (32 hot buckets); exact 256-bin parity |
| [22-row-major-vs-strided-2d-walk](22-row-major-vs-strided-2d-walk/README.md) | `fast` | **PROVEN** | 15.31 ms | 0.21 ms | **73.58x** | `=` | 2048x2048 u32 grid (16 MiB): 80.6 GB/s (60% L2 floor); sum=149533545725952 |
| [23-presized-single-buf-vs-realloc-storm](23-presized-single-buf-vs-realloc-storm/README.md) | `fast` | **PROVEN** | 17.44 ms | 1.36 ms | **12.86x** | `+57%` | 180 tiles (~42.9 MiB, mirrors spacetime 50MP rake); byte-identical output |
| [24-inline-stack-buf-vs-tiny-heap-vec](24-inline-stack-buf-vs-tiny-heap-vec/README.md) | `fast` | **PROVEN** | 24.75 ms | 2.12 ms | **11.70x** | `-22%` | 1000000 batches of 1..=8 u64s: 1M malloc/free vs 0; exact sum=2250013500000 |
| [25-swar-bytes-vs-utf8-chars-scan](25-swar-bytes-vs-utf8-chars-scan/README.md) | `fast` | **PROVEN** | 8.39 ms | 0.20 ms | **41.95x** | `+24%` | 16 MiB ASCII: 83.9 GB/s (62% L2 floor); exact 349525 newlines (zero unsafe) |
| [26-fxhash-vs-siphash-internal-map](26-fxhash-vs-siphash-internal-map/README.md) | `fast` | **PROVEN** | 14.38 ms | 1.26 ms | **11.45x** | `+78%` | 1500000 lookups in 4096-key internal u64 table; exact sum=9211061328 |
| [28-bitmask-batched-channel-and-repr-c](28-bitmask-batched-channel-and-repr-c/README.md) | `fast` | **PROVEN** | 12.87 ms | 1.63 ms | **7.91x** | `-67%` | batch64 7.91x (12.9->1.6ms); &mask vs %var 3.93x (12.1->3.1ms); repr(C) 48B->32B |
| [29-bulk-le-copy-vs-byte-decode](29-bulk-le-copy-vs-byte-decode/README.md) | `fast` | **PROVEN** | 9.10 ms | 0.59 ms | **15.38x** | `+11%` | 32 MiB RAW decode: 108.1 GB/s traffic (93% copy floor); exact parity (zero unsafe) |
| [31-radix-sort-vs-comparison-sort](31-radix-sort-vs-comparison-sort/README.md) | `fast` | **PROVEN** | 8.43 ms | 1.96 ms | **4.31x** | `=` | 1M random u32 keys: O(N) 3-pass 11-bit fused-histogram radix vs O(N log N); exact parity |
| [33-swar-crlf-vs-windows-position](33-swar-crlf-vs-windows-position/README.md) | `fast` | **PROVEN** | 15.86 ms | 0.64 ms | **24.71x** | `+104%` | 4 x 16 MiB framing scan: 104.6 GB/s (77% L2 floor); exact offset parity (zero unsafe) |
| [34-cow-str-vs-unconditional-clone](34-cow-str-vs-unconditional-clone/README.md) | `fast` | **PROVEN** | 3.80 ms | 1.46 ms | **2.61x** | `=` | 250k strings (95% already clean): 250k allocs vs 12.5k; exact output parity |
| [35-hoisted-div-and-reciprocal-multiply](35-hoisted-div-and-reciprocal-multiply/README.md) | `fast` | **PROVEN** | 4.17 ms | 0.79 ms | **5.29x** | `new` | 1920x1280 8x8 tile energy + norm (spacetime): zero inner udiv; bit-exact parity |

### Specialized for Apple Silicon (`128 B` L2 Line, `16 KiB` Pages, Unified Memory / Metal)

Calibrated to Apple M-series coherence and unified memory ceilings (x86_64 uses `64 B` lines and separate PCIe GPU memory).

| Claim | Pack | Status | Before | After | Delta | Trend | Evidence |
|---|---|---|---:|---:|---:|---|---|
| [03-apple-silicon-128b-padding](03-apple-silicon-128b-padding/README.md) | `fast` | **PROVEN** | 54.86 ns/op | 1.77 ns/op | **31.05x** | `-14%` | 8t: 8B=54.86ns, x86-64B=5.46ns, 128B=1.77ns (64B/128B=3.09x on 128B L2) |
| [14-all-core-bandwidth-floor](14-all-core-bandwidth-floor/README.md) | `fast` | **PROVEN** | 77.79 GB/s | 1048.90 GB/s | **13.48x** | `-18%` | 1-core DRAM=77.8 GB/s vs 30-core dynamic-steal=448.3 GB/s (5.8x); Metal GPU shared=1048.9 GB/s (13.5x vs 1c) |
| [30-seqlock-vs-rwlock-mutex](30-seqlock-vs-rwlock-mutex/README.md) | `fast` | **PROVEN** | 211.12 ms | 0.82 ms | **257.86x** | `-63%` | 8t 32B snapshot: RwLock=211.1ms, Mutex=47.4ms, Seqlock=0.8ms (57.9x vs Mutex) |

### Specialized for Wide SIMD and GPU Warps (`NEON`, `ser9` AVX-512, VectorWare 32-Lane Warps)

Targets portable vector lane width and zero-panic codegen so one Rust loop saturates wide CPU SIMD and GPU warps.

| Claim | Pack | Status | Before | After | Delta | Trend | Evidence |
|---|---|---|---:|---:|---:|---|---|
| [02-chunked-simd-no-panic](02-chunked-simd-no-panic/README.md) | `fast` | **PROVEN** | 25.84 ms | 0.65 ms | **39.67x** | `=` | nm panic syms: 1->0; DP 96.0 GiB/s (89% copy floor); JSON 6.51ms->0.40ms (16.32x) |
| [27-fp-ilp-8way-vs-serial-sum](27-fp-ilp-8way-vs-serial-sum/README.md) | `fast` | **PROVEN** | 23.62 ms | 1.66 ms | **14.22x** | `+12%` | 16M f64s (128 MiB): 77.1 GB/s (99% 1c-DRAM floor); breaks FADD latency chain |
| [32-narrow-u16-vs-f64-bandwidth](32-narrow-u16-vs-f64-bandwidth/README.md) | `fast` | **PROVEN** | 4.93 ms | 0.91 ms | **5.45x** | `-36%` | 256 MiB f64 -> 64 MiB u16: 70.7 GB/s (81% floor); exact sum parity |
<!-- BENCH_TABLE_END -->

## Empirical Revisions Already Captured
1. **Claim 02 (`rustc 1.101.0`):** On trivial elementwise `max(a, b)`, LLVM already auto-vectorizes scalar loops after hoisting the bounds check (leaving 1 `panic_bounds_check` symbol). On non-simple loops — loop-carried Smith-Waterman DP and early-exit JSON delimiter scans — LLVM stalls on scalar code, while `as_chunks::<16>()` erases `panic_bounds_check` (`1 -> 0`) and delivers **3x–15x** safe SIMD speedups.
2. **Claim 03 (Apple M5 Ultra):** Two threads inside one core cluster see 64-byte L1D coherence. Eight threads spanning clusters hit 128-byte L2 coherence where x86 `64B` padding stalls **2x–4x** behind `128B`, and unpadded `8B` stalls **30x+**.
3. **Claim 05 (Apple M5 Ultra):** A single floating-point accumulator capped SoA at `14.6 GiB/s` (Layer 4 `fadd` latency bound). Unrolling into 4 independent accumulators (`as_chunks::<4>()`) breaks the dependency chain and lifts SoA toward the host memory-bandwidth floor.
4. **Claim 14 (Apple M5 Ultra):** One CPU core caps at `~64–89 GB/s` (~6–8% of total DRAM; `10 Super` cores hit `~85–89 GB/s` while `20 Performance` cores cap at `~60 GB/s`). Sharding across all 30 cores with dynamic 4 MiB chunk stealing reaches `~453–486 GB/s`, while saturating the full `> 1 TB/s` DRAM ceiling (`1,033–1,063 GB/s`) uses Metal GPU `MTLResourceStorageModeShared` unified memory with zero PCIe copies.
5. **Lessons from Applying Claims to `spacetime` (Apple M5 Ultra, `rustc 1.101.0`):**
   - **Safe `as_chunks::<64>()` matches `unsafe` NEON and beats hand-written `u64` SWAR:** On byte and CRLF scans, `as_chunks::<64>()` with `hit |= u8::from(b == needle)` hits `85–110 GB/s` (matching hand-written NEON `84 GB/s` and beating 4-way `u64` SWAR `54 GB/s` by `1.6x–2.0x` with zero `unsafe`).
   - **Register-spill trap on over-unrolled `f64` loops (`roi_blur_and_anisotropy`):** Manually unrolling 5 `[f64; 4]` accumulators with unsliced indexing regressed runtime from `3.68 ms` to `6.02 ms` (`0.61x`). Pre-slicing exact row spans and accumulating row-local `f32` sums (widened to `f64` once per row) dropped runtime to `2.61 ms` (`1.41x` faster than baseline).
   - **Heterogeneous `10S+20P` thread caps (`fast_tiff`):** Hardcoding `.clamp(1, 8)` worker threads leaves ~70% of 30-core Apple Silicon bandwidth idle; scaling with dynamic chunk stealing closes the gap.
6. **Falsified on Apple M5 Ultra (Not Claimed):**
   - Branching linear scan over a slice at `N = 16` did not reliably beat `HashMap` (`0.71x–1.23x`).
   - Eytzinger BFS layout was slower than standard `partition_point` at 256 KiB (`0.80x–0.94x`).
   - `std::sync::RwLock` was **3.1x–3.8x slower** than `std::sync::Mutex` on short 99%-read critical sections (reader-count atomic ping-pong on 128 B L2); use a Seqlock (Claim 30) for small `Copy` snapshots or `Mutex` otherwise.
   - `#[cold] #[inline(never)]` slow-path extraction measured `0.97x–0.98x` (LLVM 21 already outlines cold paths on M5 Ultra).
