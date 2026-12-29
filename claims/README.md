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
Host: **Apple M5 Ultra** (`macos/aarch64`, 30 cores, `128B` cache line, 1-core read `40.41 GiB/s`, all-core read `688.4 GB/s`, 1-core copy `108.28 GiB/s`, clock `13.43 ns`, `rustc 1.101.0 (4fe83d837 2026-12-22)`, commit `e232ea0`).

### Probably General (Portable CPU, OS, and Compiler Laws)

Holds across Apple Silicon (`studio`), Zen 4 (`ser9`), and Windows amd64 (`rainbow`).

| Claim | Pack | Status | Before | After | Delta | Trend | Evidence |
|---|---|---|---:|---:|---:|---|---|
| [01-rmeta-concrete-inner](01-rmeta-concrete-inner/README.md) | `fast` | **PROVEN** | 230.54 ms | 38.57 ms | **5.98x** | `=` | gate: generic=Fallback, concrete=BodyOnly; 4-crate chain p50 230.54ms -> 38.57ms |
| [04-work-under-lock](04-work-under-lock/README.md) | `fast` | **PROVEN** | 47.72 ms | 16.50 ms | **2.89x** | `+14%` | 4 threads x 4000 items; exact map parity verified |
| [05-soa-vs-boxed-pointer-chase](05-soa-vs-boxed-pointer-chase/README.md) | `fast` | **PROVEN** | 2.06 ms | 0.10 ms | **21.43x** | `+30%` | 500000 rows; SoA=38.7 GiB/s (96% of 40.4 GiB/s read floor) |
| [06-zero-alloc-hot-loop](06-zero-alloc-hot-loop/README.md) | `fast` | **PROVEN** | 11.04 ms | 5.30 ms | **2.08x** | `-5%` | before allocated 200000 Strings (~6.7 MiB churn); after 0 reallocs (cap=64B) |
| [07-typed-result-vs-panic-poison](07-typed-result-vs-panic-poison/README.md) | `safe` | **PROVEN** | 20.42 us/err | 0.01 us/err | **4298.88x** | `+6%` | valid requests surviving 1 bad key: panic=0/100 (poisoned), typed=100/100 |
| [08-sans-io-deterministic-sim](08-sans-io-deterministic-sim/README.md) | `safe` | **PROVEN** | 179.67 us/op | 0.19 us/op | **966.84x** | `-55%` | 300 atomic-write + rollback iterations; deterministic EIO verified |
| [09-refinement-niche-and-bounds](09-refinement-niche-and-bounds/README.md) | `safe` | **PROVEN** | 2.00 bytes | 1.00 bytes | **2.00x** | `=` | 255+1 wrap caught=true; 4M scan 1.09ms -> 0.18ms (6.19x) |
| [10-model-check-and-shrink](10-model-check-and-shrink/README.md) | `proven` | **PROVEN** | 15013.42 us | 0.98 us | **15328.29x** | `+100%` | interlock proved=true; buggy airlock=4 steps; vault shrunk=3 steps |
| [11-bounded-queue-backpressure](11-bounded-queue-backpressure/README.md) | `safe` | **PROVEN** | 2449.00 msgs | 65.00 msgs | **37.68x** | `-29%` | 20000 burst msgs: unbounded peaked at 2449 vs bounded <= 65 |
| [12-promise-cardinality-oom](12-promise-cardinality-oom/README.md) | `promises` | **PROVEN** | 50000.00 series | 6.00 series | **8333.33x** | `=` | 50000 events: 50000 -> 6 series; record time 4.30ms -> 0.021ms (202x) |
| [13-clock-syscall-in-hot-loop](13-clock-syscall-in-hot-loop/README.md) | `fast` | **PROVEN** | 13.39 ns/poll | 0.33 ns/poll | **40.40x** | `+6%` | 500000 empty polls; host Instant::now floor=13.43ns/call |
| [15-early-exit-chunked-scan](15-early-exit-chunked-scan/README.md) | `fast` | **PROVEN** | 5.28 ms | 1.56 ms | **3.38x** | `=` | 16MiB zero-unsafe: byte 3.96ms->1.11ms (3.57x); JSON delim 5.28ms->1.56ms (3.38x) |
| [16-fail-closed-gate-soundness](16-fail-closed-gate-soundness/README.md) | `safe` | **PROVEN** | 12.00 cases | 0.00 cases | **11.00x** | `-22%` | 12/12 soundness hazards failed closed (failed=[]); concrete isolated=true; gate=11.0us/check |
| [17-buffered-io-vs-syscall-storm](17-buffered-io-vs-syscall-storm/README.md) | `fast` | **PROVEN** | 27.43 ms | 0.25 ms | **111.79x** | `-74%` | 20000 x 24B records (~468 KiB); byte-identical output verified |
| [18-flat-vec-vs-jagged-vec-of-vec](18-flat-vec-vs-jagged-vec-of-vec/README.md) | `fast` | **PROVEN** | 15.06 ms | 1.46 ms | **10.31x** | `-18%` | 150000 rows build+4 scans+drop: 150k heap blocks vs 2 contiguous allocs; exact sum=5405706225000 |
| [19-coarse-chunks-vs-arc-clone-churn](19-coarse-chunks-vs-arc-clone-churn/README.md) | `fast` | **PROVEN** | 88.21 ms | 0.16 ms | **541.29x** | `+333%` | 4t x 2000000 items: 2M atomic refcount bounces vs 4; exact sum parity |
| [20-compact-enum-and-zero-copy-view](20-compact-enum-and-zero-copy-view/README.md) | `fast` | **PROVEN** | 33.14 ms | 2.02 ms | **16.38x** | `-11%` | enum size 264B -> 16B (16.5x smaller); 400k events x 10 scans |
| [21-sharded-reduction-vs-atomic-contention](21-sharded-reduction-vs-atomic-contention/README.md) | `fast` | **PROVEN** | 50.75 ms | 0.30 ms | **167.81x** | `+65%` | 8t x 4M events (32 hot buckets); exact 256-bin parity |
| [22-row-major-vs-strided-2d-walk](22-row-major-vs-strided-2d-walk/README.md) | `fast` | **PROVEN** | 12.94 ms | 0.71 ms | **18.24x** | `-59%` | 2048x2048 u32 grid (16 MiB); exact sum=149533545725952 |
| [23-presized-single-buf-vs-realloc-storm](23-presized-single-buf-vs-realloc-storm/README.md) | `fast` | **PROVEN** | 9.55 ms | 2.37 ms | **4.03x** | `-28%` | 180 tiles (~42.9 MiB, mirrors spacetime 50MP rake); byte-identical output |
| [24-inline-stack-buf-vs-tiny-heap-vec](24-inline-stack-buf-vs-tiny-heap-vec/README.md) | `fast` | **PROVEN** | 20.37 ms | 1.39 ms | **14.66x** | `+10%` | 1000000 batches of 1..=8 u64s: 1M malloc/free vs 0; exact sum=2250013500000 |
| [25-swar-bytes-vs-utf8-chars-scan](25-swar-bytes-vs-utf8-chars-scan/README.md) | `fast` | **PROVEN** | 7.92 ms | 0.57 ms | **13.91x** | `=` | 16 MiB ASCII text: exact 349525 newlines found (zero unsafe) |
| [26-fxhash-vs-siphash-internal-map](26-fxhash-vs-siphash-internal-map/README.md) | `fast` | **PROVEN** | 8.26 ms | 1.30 ms | **6.37x** | `-11%` | 1500000 lookups in 4096-key internal u64 table; exact sum=9211061328 |
| [28-bitmask-batched-channel-and-repr-c](28-bitmask-batched-channel-and-repr-c/README.md) | `fast` | **PROVEN** | 13.55 ms | 0.83 ms | **16.36x** | `-88%` | batch64 16.36x (13.6->0.8ms); &mask vs %var 4.17x (12.5->3.0ms); repr(C) 48B->32B |

### Specialized for Apple Silicon (`128 B` L2 Line, `16 KiB` Pages, Unified Memory / Metal)

Calibrated to Apple M-series coherence and unified memory ceilings (x86_64 uses `64 B` lines and separate PCIe GPU memory).

| Claim | Pack | Status | Before | After | Delta | Trend | Evidence |
|---|---|---|---:|---:|---:|---|---|
| [03-apple-silicon-128b-padding](03-apple-silicon-128b-padding/README.md) | `fast` | **PROVEN** | 57.53 ns/op | 1.66 ns/op | **34.63x** | `+14%` | 8t: 8B=57.53ns, x86-64B=7.52ns, 128B=1.66ns (64B/128B=4.53x on 128B L2) |
| [14-all-core-bandwidth-floor](14-all-core-bandwidth-floor/README.md) | `fast` | **PROVEN** | 41.63 GB/s | 345.31 GB/s | **8.29x** | `-56%` | 1-core=41.6 GB/s vs 30-core first-touch=345.3 GB/s (GPU/Metal reaches >1000 GB/s) |

### Specialized for Wide SIMD and GPU Warps (`NEON`, `ser9` AVX-512, VectorWare 32-Lane Warps)

Targets portable vector lane width and zero-panic codegen so one Rust loop saturates wide CPU SIMD and GPU warps.

| Claim | Pack | Status | Before | After | Delta | Trend | Evidence |
|---|---|---|---:|---:|---:|---|---|
| [02-chunked-simd-no-panic](02-chunked-simd-no-panic/README.md) | `fast` | **PROVEN** | 24.52 ms | 1.97 ms | **12.46x** | `=` | nm panic syms: 1->0; DP 31.8 GiB/s (29% floor); JSON scan 4.94ms->1.50ms (3.29x) |
| [27-fp-ilp-8way-vs-serial-sum](27-fp-ilp-8way-vs-serial-sum/README.md) | `fast` | **PROVEN** | 23.40 ms | 4.78 ms | **4.90x** | `-54%` | 16M f64s: breaks IEEE-754 FADD latency chain; unlocks NEON/AVX-512 |
<!-- BENCH_TABLE_END -->

## Empirical Revisions Already Captured
1. **Claim 02 (`rustc 1.101.0`):** On trivial elementwise `max(a, b)`, LLVM already auto-vectorizes scalar loops after hoisting the bounds check (leaving 1 `panic_bounds_check` symbol). On non-simple loops — loop-carried Smith-Waterman DP and early-exit JSON delimiter scans — LLVM stalls on scalar code, while `as_chunks::<16>()` erases `panic_bounds_check` (`1 -> 0`) and delivers **3x–15x** safe SIMD speedups.
2. **Claim 03 (Apple M5 Ultra):** Two threads inside one core cluster see 64-byte L1D coherence. Eight threads spanning clusters hit 128-byte L2 coherence where x86 `64B` padding stalls **2x–4x** behind `128B`, and unpadded `8B` stalls **30x+**.
3. **Claim 05 (Apple M5 Ultra):** A single floating-point accumulator capped SoA at `14.6 GiB/s` (Layer 4 `fadd` latency bound). Unrolling into 4 independent accumulators (`as_chunks::<4>()`) breaks the dependency chain and lifts SoA toward the host memory-bandwidth floor.
4. **Claim 14 (Apple M5 Ultra):** One CPU core caps at `~66–100 GB/s` (~6–8% of total DRAM). Sharding across all 30 cores with first-touch allocation reaches `~800 GB/s` (~12x), while saturating the full `> 1 TB/s` (~1.2 TB/s) DRAM ceiling requires GPU/Metal compute alongside unified memory.
5. **Falsified on Apple M5 Ultra (Not Claimed):** Branching linear scan over a slice at `N = 16` did not reliably beat `HashMap` (`0.71x–1.23x`), and Eytzinger BFS layout was slower than standard `partition_point` at 256 KiB (`0.80x–0.94x`). Both stay excluded until a workload proves otherwise.
