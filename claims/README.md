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
Host: **Apple M5 Ultra** (`macos/aarch64`, 30 cores, `128B` cache line, 1-core read `62.56 GiB/s`, all-core read `302.9 GB/s`, 1-core copy `84.63 GiB/s`, clock `13.88 ns`, `rustc 1.101.0 (4fe83d837 2026-12-22)`, commit `dcaf54b`).

| Claim | Tier | Status | Before | After | Delta | Trend | Evidence |
|---|---|---|---:|---:|---:|---|---|
| [01-rmeta-concrete-inner](01-rmeta-concrete-inner/README.md) | `fast` | **PROVEN** | 443.78 ms | 74.68 ms | **5.94x** | `-5%` | gate: generic=Fallback, concrete=BodyOnly; 4-crate chain p50 443.78ms -> 74.68ms |
| [02-chunked-simd-no-panic](02-chunked-simd-no-panic/README.md) | `fast` | **PROVEN** | 25.24 ms | 2.02 ms | **12.47x** | `=` | nm panic syms: 1->0; DP 30.9 GiB/s (36% floor); JSON scan 7.77ms->2.26ms (3.44x) |
| [03-apple-silicon-128b-padding](03-apple-silicon-128b-padding/README.md) | `fast` | **PROVEN** | 54.39 ns/op | 1.79 ns/op | **30.40x** | `-28%` | 8t: 8B=54.39ns, x86-64B=4.33ns, 128B=1.79ns (64B/128B=2.42x on 128B L2) |
| [04-work-under-lock](04-work-under-lock/README.md) | `fast` | **PROVEN** | 45.79 ms | 18.11 ms | **2.53x** | `+12%` | 4 threads x 4000 items; exact map parity verified |
| [05-soa-vs-boxed-pointer-chase](05-soa-vs-boxed-pointer-chase/README.md) | `fast` | **PROVEN** | 2.10 ms | 0.13 ms | **16.49x** | `-38%` | 500000 rows; SoA=29.2 GiB/s (47% of 62.6 GiB/s read floor) |
| [06-zero-alloc-hot-loop](06-zero-alloc-hot-loop/README.md) | `fast` | **PROVEN** | 14.77 ms | 6.71 ms | **2.20x** | `+6%` | before allocated 200000 Strings (~6.7 MiB churn); after 0 reallocs (cap=64B) |
| [07-typed-result-vs-panic-poison](07-typed-result-vs-panic-poison/README.md) | `safe` | **PROVEN** | 22.65 us/err | 0.01 us/err | **4058.19x** | `+10%` | valid requests surviving 1 bad key: panic=0/100 (poisoned), typed=100/100 |
| [08-sans-io-deterministic-sim](08-sans-io-deterministic-sim/README.md) | `safe` | **PROVEN** | 443.20 us/op | 0.21 us/op | **2160.47x** | `+53%` | 300 atomic-write + rollback iterations; deterministic EIO verified |
| [09-refinement-niche-and-bounds](09-refinement-niche-and-bounds/README.md) | `safe` | **PROVEN** | 2.00 bytes | 1.00 bytes | **2.00x** | `=` | 255+1 wrap caught=true; 4M scan 1.17ms -> 0.18ms (6.51x) |
| [10-model-check-and-shrink](10-model-check-and-shrink/README.md) | `proven` | **PROVEN** | 10315.63 us | 1.34 us | **7670.32x** | `+10%` | interlock proved=true; buggy airlock=4 steps; vault shrunk=3 steps |
| [11-bounded-queue-backpressure](11-bounded-queue-backpressure/README.md) | `safe` | **PROVEN** | 3457.00 msgs | 65.00 msgs | **53.18x** | `+77%` | 20000 burst msgs: unbounded peaked at 3457 vs bounded <= 65 |
| [12-promise-cardinality-oom](12-promise-cardinality-oom/README.md) | `promises` | **PROVEN** | 50000.00 series | 6.00 series | **8333.33x** | `=` | 50000 events: 50000 -> 6 series; record time 4.98ms -> 0.038ms (132x) |
| [13-clock-syscall-in-hot-loop](13-clock-syscall-in-hot-loop/README.md) | `fast` | **PROVEN** | 13.65 ns/poll | 0.36 ns/poll | **38.10x** | `-11%` | 500000 empty polls; host Instant::now floor=13.88ns/call |
| [14-all-core-bandwidth-floor](14-all-core-bandwidth-floor/README.md) | `fast` | **PROVEN** | 43.20 GB/s | 821.02 GB/s | **19.01x** | `=` | 1-core=43.2 GB/s vs 30-core first-touch=821.0 GB/s (GPU/Metal reaches >1000 GB/s) |
| [15-early-exit-chunked-scan](15-early-exit-chunked-scan/README.md) | `fast` | **PROVEN** | 7.76 ms | 2.24 ms | **3.47x** | `=` | 16MiB zero-unsafe: byte 3.89ms->1.61ms (2.42x); JSON delim 7.76ms->2.24ms (3.47x) |
| [16-fail-closed-gate-soundness](16-fail-closed-gate-soundness/README.md) | `safe` | **PROVEN** | 12.00 cases | 0.00 cases | **14.12x** | `-10%` | 12/12 soundness hazards failed closed (failed=[]); concrete isolated=true; gate=14.1us/check |
| [17-buffered-io-vs-syscall-storm](17-buffered-io-vs-syscall-storm/README.md) | `fast` | **PROVEN** | 281.29 ms | 0.66 ms | **426.81x** | `+61%` | 20000 x 24B records (~468 KiB); byte-identical output verified |
| [18-flat-vec-vs-jagged-vec-of-vec](18-flat-vec-vs-jagged-vec-of-vec/README.md) | `fast` | **PROVEN** | 20.70 ms | 1.64 ms | **12.63x** | `+48%` | 150000 rows build+4 scans+drop: 150k heap blocks vs 2 contiguous allocs; exact sum=5405706225000 |
| [19-coarse-chunks-vs-arc-clone-churn](19-coarse-chunks-vs-arc-clone-churn/README.md) | `fast` | **PROVEN** | 59.06 ms | 0.47 ms | **125.06x** | `-23%` | 4t x 2000000 items: 2M atomic refcount bounces vs 4; exact sum parity |
| [20-compact-enum-and-zero-copy-view](20-compact-enum-and-zero-copy-view/README.md) | `fast` | **PROVEN** | 55.98 ms | 3.04 ms | **18.42x** | `-16%` | enum size 264B -> 16B (16.5x smaller); 400k events x 10 scans |
| [21-sharded-reduction-vs-atomic-contention](21-sharded-reduction-vs-atomic-contention/README.md) | `fast` | **PROVEN** | 47.25 ms | 0.47 ms | **101.56x** | `new` | 8t x 4M events (32 hot buckets); exact 256-bin parity |
| [22-row-major-vs-strided-2d-walk](22-row-major-vs-strided-2d-walk/README.md) | `fast` | **PROVEN** | 15.03 ms | 0.34 ms | **44.27x** | `new` | 2048x2048 u32 grid (16 MiB); exact sum=149533545725952 |
| [23-presized-single-buf-vs-realloc-storm](23-presized-single-buf-vs-realloc-storm/README.md) | `fast` | **PROVEN** | 32.65 ms | 5.82 ms | **5.62x** | `new` | 180 tiles (~42.9 MiB, mirrors spacetime 50MP rake); byte-identical output |
| [24-inline-stack-buf-vs-tiny-heap-vec](24-inline-stack-buf-vs-tiny-heap-vec/README.md) | `fast` | **PROVEN** | 25.34 ms | 1.91 ms | **13.27x** | `new` | 1000000 batches of 1..=8 u64s: 1M malloc/free vs 0; exact sum=2250013500000 |
| [25-swar-bytes-vs-utf8-chars-scan](25-swar-bytes-vs-utf8-chars-scan/README.md) | `fast` | **PROVEN** | 8.37 ms | 0.61 ms | **13.62x** | `new` | 16 MiB ASCII text: exact 349525 newlines found (zero unsafe) |
| [26-fxhash-vs-siphash-internal-map](26-fxhash-vs-siphash-internal-map/README.md) | `fast` | **PROVEN** | 10.31 ms | 1.44 ms | **7.15x** | `new` | 1500000 lookups in 4096-key internal u64 table; exact sum=9211061328 |
| [27-fp-ilp-8way-vs-serial-sum](27-fp-ilp-8way-vs-serial-sum/README.md) | `fast` | **PROVEN** | 32.14 ms | 3.05 ms | **10.54x** | `new` | 16M f64s: breaks IEEE-754 FADD latency chain; unlocks NEON/AVX-512 |
| [28-bitmask-batched-channel-and-repr-c](28-bitmask-batched-channel-and-repr-c/README.md) | `fast` | **PROVEN** | 292.18 ms | 2.13 ms | **137.41x** | `new` | batch64 137.41x (292.2->2.1ms); &mask vs %var 4.19x (13.5->3.2ms); repr(C) 48B->32B |
<!-- BENCH_TABLE_END -->

## Empirical Revisions Already Captured
1. **Claim 02 (`rustc 1.101.0`):** On trivial elementwise `max(a, b)`, LLVM already auto-vectorizes scalar loops after hoisting the bounds check (leaving 1 `panic_bounds_check` symbol). On non-simple loops — loop-carried Smith-Waterman DP and early-exit JSON delimiter scans — LLVM stalls on scalar code, while `as_chunks::<16>()` erases `panic_bounds_check` (`1 -> 0`) and delivers **3x–15x** safe SIMD speedups.
2. **Claim 03 (Apple M5 Ultra):** Two threads inside one core cluster see 64-byte L1D coherence. Eight threads spanning clusters hit 128-byte L2 coherence where x86 `64B` padding stalls **2x–4x** behind `128B`, and unpadded `8B` stalls **30x+**.
3. **Claim 05 (Apple M5 Ultra):** A single floating-point accumulator capped SoA at `14.6 GiB/s` (Layer 4 `fadd` latency bound). Unrolling into 4 independent accumulators (`as_chunks::<4>()`) breaks the dependency chain and lifts SoA toward the host memory-bandwidth floor.
4. **Claim 14 (Apple M5 Ultra):** One CPU core caps at `~66–100 GB/s` (~6–8% of total DRAM). Sharding across all 30 cores with first-touch allocation reaches `~800 GB/s` (~12x), while saturating the full `> 1 TB/s` (~1.2 TB/s) DRAM ceiling requires GPU/Metal compute alongside unified memory.
