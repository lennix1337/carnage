# `anomalyco/blood` Rust Variations + Carnage Benchmarks

These four standalone crates are Carnage-audited counterparts to the four Rust benchmark variations in [`anomalyco/blood`](https://github.com/anomalyco/blood) (`dev` branch, commit `215518e0`):

1. [`1brc/`](1brc/) — One Billion Row Challenge (`bench/1brc/rust_1brc.rs` vs `blood_1brc.blood`)
2. [`wasm/`](wasm/) — 6-kernel freestanding `wasm32-unknown-unknown` suite (`bench/wasm/rust/` vs `bench/wasm/blood/`)
3. [`scheduler-eval/`](scheduler-eval/) — 16 scheduler workloads `w1`–`w16` (`bench/scheduler-eval/rust/` vs `blood/`)
4. [`rbench/`](rbench/) — 51-test incremental check/test rival from `bench/blood-test/run.sh`

## Run & Verify

```bash
# Fast CI verification gate (carnage analyze + ratchet --check + cargo test >0 passed on all 4 crates):
cargo run --release --bin blood_examples_bench -- --check

# Local Carnage-only verification + W1..W16 checksum-verified timing + rbench run:
# (Does NOT run Blood or baseline Rust; pass --blood <path> to validate a Blood binary path.)
cargo run --release --bin blood_examples_bench
```

To reproduce the 3-way comparison tables below against Blood `0.0.26` and upstream baseline Rust:
- **1BRC (1B rows):** generate `measurements_1b.txt` (`13,795,314,997` B / `12.85 GiB`) with `gen_1brc 1000000000 measurements_1b.txt`, verify exact SHA-256 `136eeb99f5bc39946b2d3a36ca8e4c18e436e7f98567f4724d91f3b1e2503533` across all 3 binaries, and time 6 balanced ABBA blocks (`3×[R,B,C] + 3×[C,B,R]`) via `/usr/bin/time -p`.
- **WASM (`wasm32-unknown-unknown`):** build all 3 `.wasm` modules with `blood build bench.wasm.root --release --emit cdylib --target wasm32-unknown-unknown` (LLVM 23 `clang` + `wasm-ld`) and `cargo build --release --target wasm32-unknown-unknown` (`+simd128`, `--stack-first`, `-zstack-size=1048576`), verify 0 host imports + 0 `name` custom sections + distinct SHA-256 & raw bytes + 10× liveness (`∈ [8.5, 11.5]`) + exact `expected.tsv` rolling-fold checksum on every timed sample in `wasmtime 52.0.1`.
- **Scheduler-eval (`w1`–`w16`):** build baseline Rust and Carnage with `RUSTFLAGS="-C target-cpu=native"`, set `BLOOD_THREADS=8` for Blood, and run 6 balanced ABBA blocks checking every pinned checksum.
- **`rbench` (51 tests):** compare exact 51-test suites (`cargo test --lib` without `tests/prop.rs` vs Blood's 51 tests vs `carnage` with `RUSTUP_TOOLCHAIN=nightly` and resident `carnage-driver`).

## Methodology & Fairness Disclosure

- **Single snapshot:** Apple M5 Ultra (`aarch64-apple-darwin`, 30 cores, 96 GB unified memory), `blood 0.0.26 (#26b18274)`, `rustc 1.101.0` (stable) / `rustc 1.103.0-nightly` (`carnage-driver`), `wasmtime 52.0.1`, LLVM `23.1.8` (`wasm-ld`).
- **Scope:** These numbers compare specific Rust implementations against Blood `0.0.26` on one macOS ARM64 machine, not a general compiler-performance claim.
- **Balanced sampling:** Every runtime row reports the **median of 6 balanced ABBA samples** (`3×[Rust, Blood, Carnage]` alternating with `3×[Carnage, Blood, Rust]`). Ratios are computed from the measured medians.
- **Exact parity & fault injection:** Every timed sample verified exact checksums (`1brc` SHA-256 `136eeb99f5bc3994...`, `wasm` rolling-fold `expected.tsv` with per-sample `seed`, and `scheduler-eval` pinned digests). Fault injection verified `exit=101` on `rbench` (`fold_sum -> 0u64`) and `exit=1` (`E0308`) on `blood-examples`.
- **Implementation differences disclosed up front:**
  - `1brc`: Original `rust_1brc.rs` fails to compile on ARM64 (`std::arch::x86_64`). Baseline Rust is a minimal scalar-patched `mmap` port (`6` unsafe expression blocks + `1` unsafe extern declaration). Carnage uses 30-thread safe `FileExt::read_at` (`0 unsafe`, `#![forbid(unsafe_code)]`), strict row/newline validation, bounded 16,384-slot probing, and exact integer tenths rounding matching Blood.
  - `wasm`: `csv_parse`/`csv_count` enforce Blood's `Options::rfc4180()` rules (`65,536` fields/row, `16 MiB` field cap, lenient trailing text after closing quote as `Plain`). `regex_teddy` runs `aho-corasick` (`LeftmostLongest`) in Rust/Carnage vs `regex.Teddy` (SIMD128) in Blood. `json_ndjson` runs fixed-schema NDJSON decoding for the 5 benchmark fields (`id`, `ts`, `lat`, `level`, `msg`) with upstream-matched line framing (`\n` split; empty LF skipped; blank CRLF/whitespace-only rejected), duplicate-key rejection, unknown-field RFC 8259 skipping, and `\uXXXX` / surrogate-pair decoding (`0 serde`, `0 unsafe` in `kernels.rs`). Native `rlib` exposes only safe slice APIs (`ffi` is gated to `#[cfg(target_arch = "wasm32")]` with `pub unsafe extern "C" fn`).
  - `scheduler-eval`: Speedups over Blood on `w2`, `w4 pingpong`, `w8 rt`, and `w15` come from Rust's `rayon`/`tokio` runtimes, not `carnage`. On `w6 std`, Rust spawns **64 OS threads** (`os_threads=64`), whereas `w6 rt` and Blood run 64 tasks on **8 workers** (`os_threads=8`). `w8` excludes its 200 ms idle sleep interval from `elapsed_ns` on all three.

## 1. `1brc` — 1,000,000,000 Rows (`12.85 GiB` / `13.80 GB`, warm cache, 6-sample ABBA)

| Metric | Rust scalar `mmap` | Blood `0.0.26` | Carnage (`read_at`) | Carnage vs Blood / Rust |
|---|---:|---:|---:|---:|
| Median wall time | `1,902.85 ms` *(min `737.57`, max `2,245.89`)* | `13,305.40 ms` *(min `11,209.24`, max `14,411.41`)* | **`624.17 ms`** *(min `587.17`, max `1,504.58`)* | **21.32×** / **3.05×** |
| Throughput | `6.75 GiB/s` | `0.97 GiB/s` | **`20.58 GiB/s`** | **21.32×** / **3.05×** |
| Median CPU (`user` / `sys`) | `11.25 s` / `2.08 s` | `4.53 s` / `15.46 s` | `11.74 s` / **`1.12 s`** | Blood uses 2.6× less user CPU, 13.8× more sys CPU |
| `unsafe` | `6` blocks + `1` extern | `0` (native runtime FFI) | **`0`** (`#![forbid(unsafe_code)]`) | Zero `unsafe` |
| Validation & rounding | Unchecked bytes, `f64` mean | Strict rows, integer tenths | Strict rows, integer tenths, bounded table | Exact parity (`136eeb99f5bc3994...`) |

## 2. `wasm` — Freestanding `wasm32-unknown-unknown` in `wasmtime 52.0.1` (6-sample ABBA)

All three `.wasm` modules pass all 6 anti-cheat gates (`0` host imports, `0` `name` custom sections, distinct SHA-256 + raw bytes, fixture copied once outside the loop, `10×` liveness ratio `∈ [8.5, 11.5]` per module on every kernel, exact rolling-fold checksum checked on every timed sample).
- **Binary sizes:** Rust (`serde_json`) **`251,504 B`** (`245.61 KiB`) | Blood `0.0.26` **`199,838 B`** (`195.15 KiB`) | Carnage **`200,875 B`** (`196.17 KiB`, `-50,629 B` / **`-49.44 KiB`** vs Rust).

| Kernel (fixture) | Rust (`wasm32 +simd128`) | Blood `0.0.26` (`wasm32`) | Carnage (`wasm32 +simd128`) | Carnage vs Blood / Rust | Notes |
|---|---:|---:|---:|---:|---|
| `csv_parse` (`881,124 B`) | `0.482 ms` | **`0.382 ms`** | `0.497 ms` | `0.77×` / `0.97×` | Blood wins via 64B SIMD mask |
| `csv_count` (`881,124 B`) | `0.504 ms` | **`0.238 ms`** | `0.491 ms` | `0.48×` / `1.02×` | Blood wins via 64B SIMD mask |
| `regex_teddy` (`4,670,098 B`) | `7.753 ms` (`aho-corasick`) | **`0.628 ms`** (`regex.Teddy`) | `7.732 ms` (`aho-corasick`) | `0.08×` / `1.00×` | `aho-corasick` has no `wasm32` SIMD128 Teddy; Blood is **12.3×** faster |
| `json_ndjson` (`6,143,230 B`) | `10.429 ms` (`serde_json`) | `14.450 ms` (`std.json`) | **`7.957 ms`** (RFC 8259 fixed-schema) | **1.82×** / **1.31×** | Carnage wins; zero `serde`, full framing + dup reject + unknown skip |
| `blake3_4mb` (`4 MiB`) | **`1.774 ms`** | `1.778 ms` | `1.780 ms` | `1.00×` / `1.00×` | Statistical tie (`wasm32_simd`) |
| `sha256_4mb` (`4 MiB`) | `7.874 ms` | **`7.682 ms`** | `7.923 ms` | `0.97×` / `0.99×` | All 3 scalar on `wasm32`; matched `sha2` features |

## 3. `scheduler-eval` — All 20 Measured Cases (`w1`–`w16`, `BLOOD_THREADS=8`, 6-sample ABBA)

Every measured row is listed below with zero omissions. Rust and Carnage use the same `rayon` and `tokio` runtimes on `rt` workloads, while Carnage adds error propagation, unwind safety, and capacity bounds in `common.rs` and `w9_16_brownouts.rs`, so small deltas (`~0.93×–1.07×`) reflect run-to-run scheduling dispersion rather than a Carnage speedup.

| Workload | Runtime / OS Threads | Rust (Baseline) | Blood `0.0.26` | Carnage (Rust) | Carnage vs Blood / Rust | Notes |
|---|---|---:|---:|---:|---:|---|
| `w1` uniform | `rayon` (`8` threads) | `10.68 ms` | `11.04 ms` | `10.82 ms` | `1.02×` / `0.99×` | Tie across all three |
| `w1` skewed | `rayon` (`8` threads) | `10.77 ms` | `11.11 ms` | `10.77 ms` | `1.03×` / `1.00×` | Tie across all three |
| `w2` fork-join (`196,417` forks) | `rayon` (`8` threads) | `15.28 ms`\* | `6.40 ms` | **`1.71 ms`**\* | **3.75×** / `8.95×`\* | \*Identical `rayon` code; wide raw dispersion: Rust `[0.87..20.11] ms` vs Carnage `[0.78..3.83] ms` (statistical equivalence unestablished) |
| `w3` blocking (`256` tasks) | `tokio` (`8` workers + blocking pool) | `71.31 ms` | **`10.90 ms`** | `60.67 ms` | `0.18×` / `1.18×` | Blood wins (`5.6×`) |
| `w4` pingpong (`5,000` round trips, `10,000` msgs) | `tokio` (`8` threads) | `1.75 ms` | `7.00 ms` | **`1.53 ms`** | **4.57×** / `1.14×` | `p99`: Rust `4.1 µs` / Blood `5.8 µs` / Carnage `3.4 µs` (`tokio` drives lead) |
| `w4` mpmc (`100,000` msgs) | `tokio` (`8` threads) | `24.98 ms` | **`5.82 ms`** | `25.17 ms` | `0.23×` / `0.99×` | Blood wins (`4.3×`); `carnage` flags `Mutex<mpsc::Receiver>` |
| `w5` server shards (`8` shards) | `tokio` (`8` threads) | `134.16 ms` | **`70.16 ms`** | `133.31 ms` | `0.53×` / `1.01×` | `p99`: Rust `399 µs` / Blood `312 µs` / Carnage `373 µs` |
| `w6` mutex (`64` tasks × `20k` locks) | `tokio` (**`8` OS threads**) | `102.78 ms` | **`34.46 ms`** | `98.98 ms` | `0.35×` / `1.04×` | Matched 8-worker budget; Blood wins (`2.9×`) |
| `w6` mutex (`64` tasks × `20k` locks) | `std` (**`64` OS threads**) | **`26.22 ms`** | `34.71 ms` *(8 workers)* | `27.38 ms` | *(unmatched threads)* / `0.96×` | Different OS thread budgets (`64` vs `8`); not an apples-to-apples speedup |
| `w7` preemption hog | `tokio` (`8` threads) | **`55.32 ms`** | `58.10 ms` | `58.82 ms` | `0.99×` / `0.94×` | Tie across all three |
| `w8` fork flood (`100k` tasks, excl. 200 ms idle) | `tokio` (`8` threads) | **`61.47 ms`** | `227.85 ms` | `66.36 ms` | **3.43×** / `0.93×` | `tokio` drives lead over Blood |
| `w8` fork flood (`100k` tasks, excl. 200 ms idle) | `std` (`8` threads) | **`90.13 ms`** | `100.99 ms` | `125.24 ms` | `0.81×` / `0.72×` | Carnage `Pool` adds `catch_unwind` + `OnceLock` unwind safety |
| `w9` dead-conn pool (`64` RPCs) | `tokio` (`8` threads) | `113.91 ms` | **`109.80 ms`** | `113.06 ms` | `0.97×` / `1.01×` | Tie across all three |
| `w10` waves (`32` × `512` jobs) | `rayon` (`8` threads) | `315.57 ms` | **`108.44 ms`** | `406.52 ms` | `0.27×` / `0.78×` | Blood wins (`2.9–3.7×`) |
| `w11` cancelled agents (`4` rounds) | `tokio` (`8` threads) | `1,032.54 ms` | **`1,014.41 ms`** | `1,042.27 ms` | `0.97×` / `0.99×` | Timer-bound tie |
| `w12` burst (`8,192` × `8` waves) | `tokio` (`8` threads) | `1,713.32 ms` | **`588.49 ms`** | `1,300.36 ms` | `0.45×` / `1.32×` | Blood wins (`2.2×`) |
| `w13` locked shards (`8` rounds) | `tokio` (`8` threads) | `777.74 ms` | **`670.24 ms`** | `753.03 ms` | `0.89×` / `1.03×` | Blood wins (`1.12×`) |
| `w14` wakequake (`16` waves) | `tokio` (`8` threads) | `1,118.75 ms` | **`505.68 ms`** | `1,380.16 ms` | `0.37×` / `0.81×` | Blood wins (`2.2–2.7×`) |
| `w15` bitrev joins (`32` × `4,096`) | `tokio` (`8` threads) | **`68.94 ms`** | `122.09 ms` | `71.25 ms` | **1.71×** / `0.97×` | `tokio` drives lead over Blood |
| `w16` drain (`10` epochs) | `tokio` (`8` threads) | `517.11 ms` | **`69.41 ms`** | `481.42 ms` | `0.14×` / `1.07×` | Blood wins (`6.9×`) |

## 4. `rbench` — Exact 51-Test Incremental Check & Test (6 samples, fault injection `exit=101`)

All three suites run the exact same **51 tests** (50 arithmetic cases + 1 probe; property testing lives separately in `tests/prop.rs`).

| Edit scenario | Cargo (`--lib`) | Blood `0.0.26` | Carnage (`driver=ready`) | Carnage vs Blood / Cargo |
|---|---:|---:|---:|---:|
| `fn-body check` (`fold_sum`) | `112.45 ms` | `37.79 ms` | **`14.36 ms`** *(min `11.73 ms`)* | **2.63×** / **7.83×** |
| `fn-body test` (all 51 impacted) | **`318.29 ms`** | `657.32 ms` | `464.62 ms` *(fail-closed on `include!`)* | **1.41×** / `0.69×` |
| `test-only edit` (`case_01`, 1 impacted) | `237.16 ms` *(filtered `case_01`)* | **`197.28 ms`** *(auto-cached)* | `338.73 ms` *(fail-closed on `include!`)* | `0.58×` / `0.70×` |

## 5. Carnage 4-Pack Audit & Exemption Disclosure (`fast`, `safe`, `live`, `verify`, `hot = true`)

Ratchet files store **unique `(category, file::fn::rule)` keys**, not raw per-callsite counts. Both metrics and all manifest exemptions are disclosed below:

| Crate | Crate Type | Card (`hot\|vel\|safe`) | Ratchet Keys (`total`) | `unsafe` Keys | `panic` Function Keys (Prod Sites) | Manifest Exemptions |
|---|---|---:|---:|---:|---:|---|
| **`1brc`** | `lib` + `bin` | **`0\|0\|0`** | `18` (`3` build, `15` dep; incl. `+1` Linux `x86_64` `dep cpufeatures`) | **`0`** (`#![forbid(unsafe_code)]`) | **`0`** (`0` sites) | `allow_io = ["main"]` |
| **`wasm`** | `cdylib` + `rlib` | **`0\|0\|0`** | `45` (`3` build, `31` dep, `1` proc_macro, `10` unsafe) | `10` (all in `#[cfg(wasm32)] ffi.rs`) | **`0`** (`0` sites) | `allow_ffi = ["ffi"]`, `allow_native = ["libc"]` |
| **`scheduler-eval`** | `bin` only\* | `5\|0\|13` | `62` (`5` hot, `13` live, `17` panic, `1` unsafe, `26` build/dep; incl. `+1` Linux `x86_64` `dep cpufeatures`) | `1` (`common.rs` clock FFI) | `17` keys (`45` prod sites; was `49` across `18` keys pre-`w16` fix) | `allow_ffi = ["common"]`, `allow_io` (7 modules), `allow_native = ["libc"]` |
| **`rbench`** | `lib` | **`0\|0\|0`** | `18` (`3` build, `15` dep; incl. `+1` Linux `x86_64` `dep cpufeatures`) | **`0`** (`#![forbid(unsafe_code)]`) | **`0`** (`0` sites) | `allow_native = ["libc"]` |

*\*Binary-only crates (`scheduler-eval`) skip `carnage`'s library TCB inventory, Sans-IO, and `verify` checks. Its `13` remaining `safe`/`live` keys are the 10 benchmark-mandated sleep calls plus 3 `live::mutex_around_mpsc_receiver` findings in `w4` and `w9`.*
