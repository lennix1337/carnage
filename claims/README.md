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
Host: **Apple M5 Ultra** (`macos/aarch64`, 30 cores, `128B` cache line, 1-core read `77.33 GiB/s`, all-core read `369.9 GB/s`, 1-core copy `130.83 GiB/s`, clock `14.50 ns`, `rustc 1.101.0 (4fe83d837 2026-12-22)`, commit `2cbea9d`).

| Claim | Tier | Status | Before | After | Delta | Trend | Evidence |
|---|---|---|---:|---:|---:|---|---|
| [01-rmeta-concrete-inner](01-rmeta-concrete-inner/README.md) | `fast` | **PROVEN** | 268.23 ms | 53.20 ms | **5.04x** | `+18%` | gate: generic=Fallback, concrete=BodyOnly; 4-crate chain p50 268.23ms -> 53.20ms |
| [02-chunked-simd-no-panic](02-chunked-simd-no-panic/README.md) | `fast` | **PROVEN** | 29.82 ms | 2.25 ms | **13.24x** | `+9%` | nm panic syms: 1->0; DP 27.8 GiB/s (21% floor); JSON scan 5.48ms->1.48ms (3.69x) |
| [03-apple-silicon-128b-padding](03-apple-silicon-128b-padding/README.md) | `fast` | **PROVEN** | 64.93 ns/op | 1.82 ns/op | **35.65x** | `+48%` | 8t: 8B=64.93ns, x86-64B=4.84ns, 128B=1.82ns (64B/128B=2.66x on 128B L2) |
| [04-work-under-lock](04-work-under-lock/README.md) | `fast` | **PROVEN** | 55.33 ms | 10.60 ms | **5.22x** | `-33%` | 4 threads x 4000 items; exact map parity verified |
| [05-soa-vs-boxed-pointer-chase](05-soa-vs-boxed-pointer-chase/README.md) | `fast` | **PROVEN** | 3.09 ms | 0.09 ms | **34.42x** | `+21%` | 500000 rows; SoA=41.5 GiB/s (54% of 77.3 GiB/s read floor) |
| [06-zero-alloc-hot-loop](06-zero-alloc-hot-loop/README.md) | `fast` | **PROVEN** | 11.58 ms | 5.57 ms | **2.08x** | `-13%` | before allocated 200000 Strings (~6.7 MiB churn); after 0 reallocs (cap=64B) |
| [07-typed-result-vs-panic-poison](07-typed-result-vs-panic-poison/README.md) | `safe` | **PROVEN** | 27.21 us/err | 0.01 us/err | **3818.55x** | `+9%` | valid requests surviving 1 bad key: panic=0/100 (poisoned), typed=100/100 |
| [08-sans-io-deterministic-sim](08-sans-io-deterministic-sim/README.md) | `safe` | **PROVEN** | 271.88 us/op | 0.22 us/op | **1252.42x** | `-24%` | 300 atomic-write + rollback iterations; deterministic EIO verified |
| [09-refinement-niche-and-bounds](09-refinement-niche-and-bounds/README.md) | `safe` | **PROVEN** | 2.00 bytes | 1.00 bytes | **2.00x** | `=` | 255+1 wrap caught=true; 4M scan 1.13ms -> 0.23ms (4.92x) |
| [10-model-check-and-shrink](10-model-check-and-shrink/README.md) | `proven` | **PROVEN** | 13603.21 us | 1.40 us | **9740.93x** | `-31%` | interlock proved=true; buggy airlock=4 steps; vault shrunk=3 steps |
| [11-bounded-queue-backpressure](11-bounded-queue-backpressure/README.md) | `safe` | **PROVEN** | 2464.00 msgs | 65.00 msgs | **37.91x** | `+83%` | 20000 burst msgs: unbounded peaked at 2464 vs bounded <= 65 |
| [12-promise-cardinality-oom](12-promise-cardinality-oom/README.md) | `promises` | **PROVEN** | 50000.00 series | 6.00 series | **8333.33x** | `=` | 50000 events: 50000 -> 6 series; record time 3.98ms -> 0.021ms (189x) |
| [13-clock-syscall-in-hot-loop](13-clock-syscall-in-hot-loop/README.md) | `fast` | **PROVEN** | 18.25 ns/poll | 0.35 ns/poll | **52.60x** | `+24%` | 500000 empty polls; host Instant::now floor=14.50ns/call |
| [14-all-core-bandwidth-floor](14-all-core-bandwidth-floor/README.md) | `fast` | **PROVEN** | 49.46 GB/s | 421.99 GB/s | **8.53x** | `+19%` | 1-core=49.5 GB/s vs 30-core first-touch=422.0 GB/s (GPU/Metal reaches >1000 GB/s) |
| [15-early-exit-chunked-scan](15-early-exit-chunked-scan/README.md) | `fast` | **PROVEN** | 6.73 ms | 1.62 ms | **4.17x** | `new` | 16MiB zero-unsafe: byte 3.89ms->1.20ms (3.24x); JSON delim 6.73ms->1.62ms (4.17x) |
| [16-fail-closed-gate-soundness](16-fail-closed-gate-soundness/README.md) | `safe` | **PROVEN** | 12.00 cases | 0.00 cases | **21.52x** | `new` | 12/12 soundness hazards failed closed (failed=[]); concrete isolated=true; gate=21.5us/check |
| [17-buffered-io-vs-syscall-storm](17-buffered-io-vs-syscall-storm/README.md) | `fast` | **PROVEN** | 34.11 ms | 0.54 ms | **63.13x** | `new` | 20000 x 24B records (~468 KiB); byte-identical output verified |
<!-- BENCH_TABLE_END -->

## Empirical Revisions Already Captured
1. **Claim 02 (`rustc 1.101.0`):** On trivial elementwise `max(a, b)`, LLVM already auto-vectorizes scalar loops after hoisting the bounds check (leaving 1 `panic_bounds_check` symbol). On non-simple loops — loop-carried Smith-Waterman DP and early-exit JSON delimiter scans — LLVM stalls on scalar code, while `as_chunks::<16>()` erases `panic_bounds_check` (`1 -> 0`) and delivers **3x–15x** safe SIMD speedups.
2. **Claim 03 (Apple M5 Ultra):** Two threads inside one core cluster see 64-byte L1D coherence. Eight threads spanning clusters hit 128-byte L2 coherence where x86 `64B` padding stalls **2x–4x** behind `128B`, and unpadded `8B` stalls **30x+**.
3. **Claim 05 (Apple M5 Ultra):** A single floating-point accumulator capped SoA at `14.6 GiB/s` (Layer 4 `fadd` latency bound). Unrolling into 4 independent accumulators (`as_chunks::<4>()`) breaks the dependency chain and lifts SoA toward the host memory-bandwidth floor.
4. **Claim 14 (Apple M5 Ultra):** One CPU core caps at `~66–100 GB/s` (~6–8% of total DRAM). Sharding across all 30 cores with first-touch allocation reaches `~800 GB/s` (~12x), while saturating the full `> 1 TB/s` (~1.2 TB/s) DRAM ceiling requires GPU/Metal compute alongside unified memory.
