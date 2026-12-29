# Falsifiable Engineering Claims (`claims/`)

Every ratchet rule rests on a testable belief about compilers, hardware, or failure modes. Compilers improve, silicon changes, and beliefs expire.

This directory documents each claim alongside a programmatic proof benchmark ([claims_bench](../examples/src/bin/claims_bench/main.rs)) and an append-only time-series log ([history.jsonl](history.jsonl)). If any claim stops holding on a new `rustc` version or CPU, `claims_bench` exits non-zero, flags `FLIP!`, and names the exact falsified claim.

## Run & Track Over Time

```bash
# Run all 17 claims in release mode (exit 0 = all proven, non-zero = falsified):
cargo run --release --bin claims_bench

# Run all claims, append to claims/history.jsonl, and sync the table below:
cargo run --release --bin claims_bench -- --record --update-readme

# Run a single claim or emit JSON:
cargo run --release --bin claims_bench -- --filter 03-apple-silicon-128b-padding --json
```

## Latest Measured Baseline

<!-- BENCH_TABLE_START -->
Host: **Apple M5 Ultra** (`macos/aarch64`, 30 cores, `128B` cache line, 1-core read `43.58 GiB/s`, all-core read `485.6 GB/s`, 1-core copy `118.85 GiB/s`, clock `18.30 ns`, `rustc 1.101.0 (4fe83d837 2026-12-22)`, commit `84c5ea8`).

| Claim | Tier | Status | Before | After | Delta | Trend | Evidence |
|---|---|---|---:|---:|---:|---|---|
| [01-rmeta-concrete-inner](01-rmeta-concrete-inner/README.md) | `fast` | **PROVEN** | 436.97 ms | 69.81 ms | **6.26x** | `+24%` | gate: generic=Fallback, concrete=BodyOnly; 4-crate chain p50 436.97ms -> 69.81ms |
| [02-chunked-simd-no-panic](02-chunked-simd-no-panic/README.md) | `fast` | **PROVEN** | 24.97 ms | 2.08 ms | **12.03x** | `-9%` | nm panic syms: 1->0; DP 30.1 GiB/s (25% floor); JSON scan 7.05ms->1.84ms (3.84x) |
| [03-apple-silicon-128b-padding](03-apple-silicon-128b-padding/README.md) | `fast` | **PROVEN** | 73.94 ns/op | 1.75 ns/op | **42.28x** | `+19%` | 8t: 8B=73.94ns, x86-64B=8.23ns, 128B=1.75ns (64B/128B=4.71x on 128B L2) |
| [04-work-under-lock](04-work-under-lock/README.md) | `fast` | **PROVEN** | 42.13 ms | 18.60 ms | **2.26x** | `-57%` | 4 threads x 4000 items; exact map parity verified |
| [05-soa-vs-boxed-pointer-chase](05-soa-vs-boxed-pointer-chase/README.md) | `fast` | **PROVEN** | 3.39 ms | 0.13 ms | **26.51x** | `-23%` | 500000 rows; SoA=29.1 GiB/s (67% of 43.6 GiB/s read floor) |
| [06-zero-alloc-hot-loop](06-zero-alloc-hot-loop/README.md) | `fast` | **PROVEN** | 16.14 ms | 7.81 ms | **2.07x** | `=` | before allocated 200000 Strings (~6.7 MiB churn); after 0 reallocs (cap=64B) |
| [07-typed-result-vs-panic-poison](07-typed-result-vs-panic-poison/README.md) | `safe` | **PROVEN** | 24.88 us/err | 0.01 us/err | **3695.19x** | `=` | valid requests surviving 1 bad key: panic=0/100 (poisoned), typed=100/100 |
| [08-sans-io-deterministic-sim](08-sans-io-deterministic-sim/README.md) | `safe` | **PROVEN** | 304.56 us/op | 0.22 us/op | **1412.00x** | `+13%` | 300 atomic-write + rollback iterations; deterministic EIO verified |
| [09-refinement-niche-and-bounds](09-refinement-niche-and-bounds/README.md) | `safe` | **PROVEN** | 2.00 bytes | 1.00 bytes | **2.00x** | `=` | 255+1 wrap caught=true; 4M scan 1.16ms -> 0.24ms (4.81x) |
| [10-model-check-and-shrink](10-model-check-and-shrink/README.md) | `proven` | **PROVEN** | 10102.79 us | 1.45 us | **6948.47x** | `-29%` | interlock proved=true; buggy airlock=4 steps; vault shrunk=3 steps |
| [11-bounded-queue-backpressure](11-bounded-queue-backpressure/README.md) | `safe` | **PROVEN** | 1956.00 msgs | 65.00 msgs | **30.09x** | `-21%` | 20000 burst msgs: unbounded peaked at 1956 vs bounded <= 65 |
| [12-promise-cardinality-oom](12-promise-cardinality-oom/README.md) | `promises` | **PROVEN** | 50000.00 series | 6.00 series | **8333.33x** | `=` | 50000 events: 50000 -> 6 series; record time 8.04ms -> 0.021ms (377x) |
| [13-clock-syscall-in-hot-loop](13-clock-syscall-in-hot-loop/README.md) | `fast` | **PROVEN** | 16.07 ns/poll | 0.37 ns/poll | **42.96x** | `-18%` | 500000 empty polls; host Instant::now floor=18.30ns/call |
| [14-all-core-bandwidth-floor](14-all-core-bandwidth-floor/README.md) | `fast` | **PROVEN** | 37.78 GB/s | 727.58 GB/s | **19.26x** | `+126%` | 1-core=37.8 GB/s vs 30-core first-touch=727.6 GB/s (GPU/Metal reaches >1000 GB/s) |
| [15-early-exit-chunked-scan](15-early-exit-chunked-scan/README.md) | `fast` | **PROVEN** | 7.72 ms | 2.31 ms | **3.34x** | `-20%` | 16MiB zero-unsafe: byte 4.00ms->1.35ms (2.97x); JSON delim 7.72ms->2.31ms (3.34x) |
| [16-fail-closed-gate-soundness](16-fail-closed-gate-soundness/README.md) | `safe` | **PROVEN** | 12.00 cases | 0.00 cases | **15.67x** | `-27%` | 12/12 soundness hazards failed closed (failed=[]); concrete isolated=true; gate=15.7us/check |
| [17-buffered-io-vs-syscall-storm](17-buffered-io-vs-syscall-storm/README.md) | `fast` | **PROVEN** | 88.78 ms | 0.33 ms | **265.30x** | `+320%` | 20000 x 24B records (~468 KiB); byte-identical output verified |
| [18-flat-vec-vs-jagged-vec-of-vec](18-flat-vec-vs-jagged-vec-of-vec/README.md) | `fast` | **PROVEN** | 21.70 ms | 2.54 ms | **8.54x** | `new` | 150000 rows build+4 scans+drop: 150k heap blocks vs 2 contiguous allocs; exact sum=5405706225000 |
| [19-coarse-chunks-vs-arc-clone-churn](19-coarse-chunks-vs-arc-clone-churn/README.md) | `fast` | **PROVEN** | 71.07 ms | 0.44 ms | **162.77x** | `new` | 4t x 2000000 items: 2M atomic refcount bounces vs 4; exact sum parity |
| [20-compact-enum-and-zero-copy-view](20-compact-enum-and-zero-copy-view/README.md) | `fast` | **PROVEN** | 41.25 ms | 1.87 ms | **22.05x** | `new` | enum size 264B -> 16B (16.5x smaller); 400k events x 10 scans |
<!-- BENCH_TABLE_END -->

## Empirical Revisions Already Captured
1. **Claim 02 (`rustc 1.101.0`):** On trivial elementwise `max(a, b)`, LLVM already auto-vectorizes scalar loops after hoisting the bounds check (leaving 1 `panic_bounds_check` symbol). On non-simple loops — loop-carried Smith-Waterman DP and early-exit JSON delimiter scans — LLVM stalls on scalar code, while `as_chunks::<16>()` erases `panic_bounds_check` (`1 -> 0`) and delivers **3x–15x** safe SIMD speedups.
2. **Claim 03 (Apple M5 Ultra):** Two threads inside one core cluster see 64-byte L1D coherence. Eight threads spanning clusters hit 128-byte L2 coherence where x86 `64B` padding stalls **2x–4x** behind `128B`, and unpadded `8B` stalls **30x+**.
3. **Claim 05 (Apple M5 Ultra):** A single floating-point accumulator capped SoA at `14.6 GiB/s` (Layer 4 `fadd` latency bound). Unrolling into 4 independent accumulators (`as_chunks::<4>()`) breaks the dependency chain and lifts SoA toward the host memory-bandwidth floor.
4. **Claim 14 (Apple M5 Ultra):** One CPU core caps at `~66–100 GB/s` (~6–8% of total DRAM). Sharding across all 30 cores with first-touch allocation reaches `~800 GB/s` (~12x), while saturating the full `> 1 TB/s` (~1.2 TB/s) DRAM ceiling requires GPU/Metal compute alongside unified memory.
