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
Host: **Apple M5 Ultra** (`macos/aarch64`, 30 cores, `128B` cache line, 1-core read `95.55 GiB/s`, all-core read `450.8 GB/s`, 1-core copy `132.31 GiB/s`, clock `13.09 ns`, `rustc 1.101.0 (4fe83d837 2026-12-22)`, commit `fafd6c1`).

### Probably General (Portable CPU, OS, and Compiler Laws)

Holds across Apple Silicon (`studio`), Zen 4 (`ser9`), and Windows amd64 (`rainbow`).

| Claim | Pack | Status | Before | After | Delta | Trend | Evidence |
|---|---|---|---:|---:|---:|---|---|
| [01-rmeta-concrete-inner](01-rmeta-concrete-inner/README.md) | `fast` | **PROVEN** | 215.25 ms | 36.65 ms | **5.87x** | `=` | gate: generic=Fallback, concrete=BodyOnly; 4-crate chain p50 215.25ms -> 36.65ms |
| [04-work-under-lock](04-work-under-lock/README.md) | `fast` | **PROVEN** | 58.15 ms | 14.38 ms | **4.04x** | `+60%` | 4 threads x 4000 items; exact map parity verified |
| [05-soa-vs-boxed-pointer-chase](05-soa-vs-boxed-pointer-chase/README.md) | `fast` | **PROVEN** | 1.96 ms | 0.10 ms | **19.66x** | `+19%` | 500000 rows; SoA=37.5 GiB/s (39% of 95.5 GiB/s read floor) |
| [06-zero-alloc-hot-loop](06-zero-alloc-hot-loop/README.md) | `fast` | **PROVEN** | 11.01 ms | 5.07 ms | **2.17x** | `=` | before allocated 200000 Strings (~6.7 MiB churn); after 0 reallocs (cap=64B) |
| [07-typed-result-vs-panic-poison](07-typed-result-vs-panic-poison/README.md) | `safe` | **PROVEN** | 18.26 us/err | 0.00 us/err | **4070.66x** | `=` | valid requests surviving 1 bad key: panic=0/100 (poisoned), typed=100/100 |
| [08-sans-io-deterministic-sim](08-sans-io-deterministic-sim/README.md) | `safe` | **PROVEN** | 148.21 us/op | 0.17 us/op | **884.09x** | `-59%` | 300 atomic-write + rollback iterations; deterministic EIO verified |
| [09-refinement-niche-and-bounds](09-refinement-niche-and-bounds/README.md) | `safe` | **PROVEN** | 2.00 bytes | 1.00 bytes | **2.00x** | `=` | 255+1 wrap caught=true; 4M scan 1.08ms -> 0.18ms (6.18x) |
| [10-model-check-and-shrink](10-model-check-and-shrink/README.md) | `proven` | **PROVEN** | 15017.46 us | 1.03 us | **14619.69x** | `+91%` | interlock proved=true; buggy airlock=4 steps; vault shrunk=3 steps |
| [11-bounded-queue-backpressure](11-bounded-queue-backpressure/README.md) | `safe` | **PROVEN** | 2928.00 msgs | 64.00 msgs | **45.75x** | `-14%` | 20000 burst msgs: unbounded peaked at 2928 vs bounded <= 64 |
| [12-promise-cardinality-oom](12-promise-cardinality-oom/README.md) | `promises` | **PROVEN** | 50000.00 series | 6.00 series | **8333.33x** | `=` | 50000 events: 50000 -> 6 series; record time 3.78ms -> 0.021ms (178x) |
| [13-clock-syscall-in-hot-loop](13-clock-syscall-in-hot-loop/README.md) | `fast` | **PROVEN** | 13.19 ns/poll | 0.32 ns/poll | **40.77x** | `+7%` | 500000 empty polls; host Instant::now floor=13.09ns/call |
| [15-early-exit-chunked-scan](15-early-exit-chunked-scan/README.md) | `fast` | **PROVEN** | 5.08 ms | 1.42 ms | **3.59x** | `=` | 16MiB zero-unsafe: byte 3.73ms->1.07ms (3.48x); JSON delim 5.08ms->1.42ms (3.59x) |
| [16-fail-closed-gate-soundness](16-fail-closed-gate-soundness/README.md) | `safe` | **PROVEN** | 12.00 cases | 0.00 cases | **10.76x** | `-24%` | 12/12 soundness hazards failed closed (failed=[]); concrete isolated=true; gate=10.8us/check |
| [17-buffered-io-vs-syscall-storm](17-buffered-io-vs-syscall-storm/README.md) | `fast` | **PROVEN** | 23.50 ms | 0.23 ms | **102.26x** | `-76%` | 20000 x 24B records (~468 KiB); byte-identical output verified |
| [18-flat-vec-vs-jagged-vec-of-vec](18-flat-vec-vs-jagged-vec-of-vec/README.md) | `fast` | **PROVEN** | 14.78 ms | 1.37 ms | **10.75x** | `-15%` | 150000 rows build+4 scans+drop: 150k heap blocks vs 2 contiguous allocs; exact sum=5405706225000 |
| [19-coarse-chunks-vs-arc-clone-churn](19-coarse-chunks-vs-arc-clone-churn/README.md) | `fast` | **PROVEN** | 69.25 ms | 0.20 ms | **352.87x** | `+182%` | 4t x 2000000 items: 2M atomic refcount bounces vs 4; exact sum parity |
| [20-compact-enum-and-zero-copy-view](20-compact-enum-and-zero-copy-view/README.md) | `fast` | **PROVEN** | 15.42 ms | 1.73 ms | **8.92x** | `-52%` | enum size 264B -> 16B (16.5x smaller); 400k events x 10 scans |
| [21-sharded-reduction-vs-atomic-contention](21-sharded-reduction-vs-atomic-contention/README.md) | `fast` | **PROVEN** | 46.28 ms | 0.26 ms | **177.83x** | `+75%` | 8t x 4M events (32 hot buckets); exact 256-bin parity |
| [22-row-major-vs-strided-2d-walk](22-row-major-vs-strided-2d-walk/README.md) | `fast` | **PROVEN** | 8.84 ms | 0.28 ms | **31.96x** | `-28%` | 2048x2048 u32 grid (16 MiB); exact sum=149533545725952 |
| [23-presized-single-buf-vs-realloc-storm](23-presized-single-buf-vs-realloc-storm/README.md) | `fast` | **PROVEN** | 6.75 ms | 0.71 ms | **9.53x** | `+70%` | 180 tiles (~42.9 MiB, mirrors spacetime 50MP rake); byte-identical output |
| [24-inline-stack-buf-vs-tiny-heap-vec](24-inline-stack-buf-vs-tiny-heap-vec/README.md) | `fast` | **PROVEN** | 20.54 ms | 1.37 ms | **14.96x** | `+13%` | 1000000 batches of 1..=8 u64s: 1M malloc/free vs 0; exact sum=2250013500000 |
| [25-swar-bytes-vs-utf8-chars-scan](25-swar-bytes-vs-utf8-chars-scan/README.md) | `fast` | **PROVEN** | 7.91 ms | 0.44 ms | **17.91x** | `+31%` | 16 MiB ASCII text: exact 349525 newlines found (zero unsafe) |
| [26-fxhash-vs-siphash-internal-map](26-fxhash-vs-siphash-internal-map/README.md) | `fast` | **PROVEN** | 8.39 ms | 1.27 ms | **6.61x** | `-8%` | 1500000 lookups in 4096-key internal u64 table; exact sum=9211061328 |
| [28-bitmask-batched-channel-and-repr-c](28-bitmask-batched-channel-and-repr-c/README.md) | `fast` | **PROVEN** | 16.03 ms | 0.67 ms | **23.90x** | `-83%` | batch64 23.90x (16.0->0.7ms); &mask vs %var 4.26x (12.3->2.9ms); repr(C) 48B->32B |
| [29-bulk-le-copy-vs-byte-decode](29-bulk-le-copy-vs-byte-decode/README.md) | `fast` | **PROVEN** | 7.28 ms | 3.25 ms | **2.24x** | `new` | 32 MiB (16M u16) RAW plane decode: exact slice parity (zero unsafe) |
| [31-radix-sort-vs-comparison-sort](31-radix-sort-vs-comparison-sort/README.md) | `fast` | **PROVEN** | 8.40 ms | 2.95 ms | **2.85x** | `new` | 1M random u32 keys: O(N) 4-pass 8-bit radix vs O(N log N); exact sort parity |
| [33-swar-crlf-vs-windows-position](33-swar-crlf-vs-windows-position/README.md) | `fast` | **PROVEN** | 15.69 ms | 7.45 ms | **2.11x** | `new` | 4 x 16 MiB HTTP/protocol header framing scan; exact offset parity |
| [34-cow-str-vs-unconditional-clone](34-cow-str-vs-unconditional-clone/README.md) | `fast` | **PROVEN** | 3.75 ms | 1.38 ms | **2.72x** | `new` | 250k strings (95% already clean): 250k allocs vs 12.5k; exact output parity |

### Specialized for Apple Silicon (`128 B` L2 Line, `16 KiB` Pages, Unified Memory / Metal)

Calibrated to Apple M-series coherence and unified memory ceilings (x86_64 uses `64 B` lines and separate PCIe GPU memory).

| Claim | Pack | Status | Before | After | Delta | Trend | Evidence |
|---|---|---|---:|---:|---:|---|---|
| [03-apple-silicon-128b-padding](03-apple-silicon-128b-padding/README.md) | `fast` | **PROVEN** | 57.30 ns/op | 1.67 ns/op | **34.35x** | `+13%` | 8t: 8B=57.30ns, x86-64B=5.97ns, 128B=1.67ns (64B/128B=3.58x on 128B L2) |
| [14-all-core-bandwidth-floor](14-all-core-bandwidth-floor/README.md) | `fast` | **PROVEN** | 85.43 GB/s | 1098.82 GB/s | **12.86x** | `-32%` | 1-core=85.4 GB/s vs 30-core first-touch=1098.8 GB/s (GPU/Metal reaches >1000 GB/s) |
| [30-seqlock-vs-rwlock-mutex](30-seqlock-vs-rwlock-mutex/README.md) | `fast` | **PROVEN** | 228.94 ms | 0.30 ms | **774.10x** | `new` | 8t 32B snapshot: RwLock=228.9ms, Mutex=59.0ms, Seqlock=0.3ms (199.4x vs Mutex) |

### Specialized for Wide SIMD and GPU Warps (`NEON`, `ser9` AVX-512, VectorWare 32-Lane Warps)

Targets portable vector lane width and zero-panic codegen so one Rust loop saturates wide CPU SIMD and GPU warps.

| Claim | Pack | Status | Before | After | Delta | Trend | Evidence |
|---|---|---|---:|---:|---:|---|---|
| [02-chunked-simd-no-panic](02-chunked-simd-no-panic/README.md) | `fast` | **PROVEN** | 24.66 ms | 1.93 ms | **12.75x** | `=` | nm panic syms: 1->0; DP 32.3 GiB/s (24% floor); JSON scan 7.41ms->1.45ms (5.12x) |
| [27-fp-ilp-8way-vs-serial-sum](27-fp-ilp-8way-vs-serial-sum/README.md) | `fast` | **PROVEN** | 13.18 ms | 1.57 ms | **8.37x** | `-21%` | 16M f64s: breaks IEEE-754 FADD latency chain; unlocks NEON/AVX-512 |
| [32-narrow-u16-vs-f64-bandwidth](32-narrow-u16-vs-f64-bandwidth/README.md) | `fast` | **PROVEN** | 11.68 ms | 1.99 ms | **5.88x** | `new` | 14-bit sensor range: 4x less DRAM traffic (256 MiB -> 64 MiB); exact sum parity |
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
