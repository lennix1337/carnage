# Benchmarks & Evidence

The original benchmarks used **Apple M5 Ultra** (`aarch64-apple-darwin`, 30 cores, 96 GB unified memory, macOS 27.3) using `rustc 1.101.0` (stable) and `rustc 1.103.0-nightly` (`carnage-driver`).

## Driver ABI fallback

This run paired Rust 1.100.1 with a 1.99.0-nightly driver on macOS arm64.
The daemon reported `abi-mismatch` and used one-shot `rustc`.
The local `bench all` run used a running daemon and five edits.
The `oss_bench all 3` run used three edits per workspace without a prestarted daemon.
Both benchmarks rejected every injected fault.

| Warm operation | Cargo median | Carnage median |
|---|---:|---:|
| Local check | 333.53 ms | 221.60 ms |
| Local test | 1,844.41 ms | 46.82 ms |
| ripgrep check (`496a9db`) | 338.76 ms | 476.51 ms |
| clap check (`275db34`) | 426.16 ms | 644.08 ms |
| ratatui check (`6db589a`) | 1,410.56 ms | 1,403.95 ms |
| tokio check (`c7f8285`) | 700.26 ms | 477.32 ms |

Without a prestarted daemon, the local check took 239.89 ms versus 216.41 ms for Cargo.
That run failed the benchmark's speed check. Other builds overlapped these runs, so timings may vary.

## 1. Real OSS Rust Workspaces (`carnage` vs `cargo check --workspace`)

Each measurement applies a semantically equivalent 1-line edit inside a private function or inherent method of a leaf/core crate, then verifies that a real type error (and, for `carnage-driver`, a borrow-checker error) fails loudly.

| Workspace | Crates / `.rs` | Isolated Private Fns | Skipped Rdeps | `cargo check --workspace` (p50) | `cargo check -p <crate>` (p50) | `carnage` Stable Daemon (p50) | `carnage-driver` Nightly Targeted (p50) | Peak Speedup | Daemon RSS |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| **BurntSushi/ripgrep** (`globset/src/glob.rs`) | 10 / 81 | 268 | 4 | 305.88 ms *(575.94 ms nightly)* | 82.96 ms | 51.96 ms | **12.27 ms** *(0.77 ms typeck+borrowck)* | **46.9×** | 20.05 MB |
| **clap-rs/clap** (`clap_lex/src/lib.rs`) | 8 / 119 | 148 | 6 | 420.29 ms | 96.38 ms | **44.96 ms** | — | **9.35×** | 18.77 MB |
| **ratatui/ratatui** (`ratatui-core/src/backend/test.rs`) | 45 / 234 | 457 | 44 | 1,195.90 ms | 209.46 ms | **177.82 ms** | — | **6.73×** | 32.42 MB |
| **tokio-rs/tokio** (`tokio/src/util/rand.rs`) | 7 / 503 | 370 | 6 | 605.73 ms *(1,022.99 ms nightly)* | 35.32 ms\* | 403.44 ms | **188.13 ms** *(5.30 ms typeck+borrowck)* | **5.44×** | 15.78 MB |

*\*`cargo check -p tokio` compiles with `default = []` (zero features enabled), whereas `cargo check --workspace`, `carnage`, and `carnage-driver` compile full-featured `tokio` across all 503 files.*

## 2. Why Monolithic Crates Hit a Wall in Subprocess `rustc`

Profiling a warm incremental 1-line edit to `tokio/src/util/rand.rs` with `rustc -Z time-passes` accounts for the ~470 ms subprocess total:

| `rustc` Pass | Time | Share | Eliminated by `carnage-driver`? |
|---|---:|---:|---|
| `expand_crate` / `macro_expand_crate` (all 503 files) | 119 ms | 25.3% | Reduced via RAM `StubbingFileLoader` |
| `generate_crate_metadata` (unused `.rmeta`) | 82 ms | 17.4% | **Yes** (`Compilation::Stop`) |
| `misc_checking_3` + `privacy` + `lints` | 74 ms | 15.7% | **Yes** (unchanged items skipped) |
| `resolve_crate` / `late_resolve_crate` | 45 ms | 9.6% | Reduced via sibling stubbing |
| `coherence_checking` | 38 ms | 8.1% | **Yes** (private body cannot affect coherence) |
| `serialize_dep_graph` + incremental persistence | 38 ms | 8.1% | **Yes** (`Compilation::Stop`) |
| Remaining passes (parse, lowering, HIR/query overhead) | ~69 ms | 14.7% | Mostly eliminated by targeted query scope |
| Edited body `typeck` + `mir_borrowck` | **5.30 ms** | **1.1%** | **Kept** (100% real `rustc` soundness) |

## 3. Multi-Crate Edit-to-Check & Edit-to-Test (`fixtures/bench-ws`)

6-crate DAG (`bench-core` -> `bench-engine` -> `bench-query` / `bench-render` -> `bench-api` -> `bench-app`), 11 unit tests, 1-line edit inside `bench-core::compute_score_inner`:

| Tier / Command | p50 | p95 | Disk / Edit | RSS | Speedup vs Cargo |
|---|---:|---:|---:|---:|---:|
| Hardware floor: read all 7 `.rs` files | 0.09 ms | — | 0.00 KB | — | — |
| Hardware floor: spawn `/usr/bin/true` | 5.28 ms | 6.33 ms | 0.00 KB | 1.3 MB | — |
| T0 `cargo check --workspace` | 341.32 ms | 2,863.97 ms | 0.01 KB | 86.4 MB | 1.0× |
| T0 `cargo test --workspace --lib` | 1,006.17 ms | 1,039.89 ms | 2,999.37 KB | 112.6 MB | 1.0× |
| T0 `cargo test --workspace` | 1,321.12 ms | 1,338.48 ms | 3,130.63 KB | 112.2 MB | 1.0× |
| T1 `carnage check` (standalone) | 48.96 ms | 52.61 ms | 0.00 KB | 87.6 MB | **7.0×** |
| T2 `carnage check` (warm daemon) | 48.37 ms | 50.35 ms | 0.00 KB | 7.7 MB | **7.1×** |
| **T3 `carnage test` (daemon + Cranelift hot-patch)** | **48.02 ms** | **50.40 ms** | **0.00 KB** | **7.7 MB** | **21.0× (lib) / 27.5× (full)** |

### 100% Accounting of the 48.02 ms T3 Edit-to-Test Window

| Stage | p50 | Share | Implementation |
|---|---:|---:|---|
| T1 AST + BLAKE3 gate | `0.36 ms` | 0.7% | `stat` mtime filter + `syn::parse_file` on edited file only |
| Real `rustc` typecheck + borrowck | `43.18 ms` | 89.9% | Single-crate `rustc --emit=metadata` (5 downstream crates skipped) |
| T2 Cranelift AArch64 codegen | `0.41 ms` | 0.9% | `cranelift-jit` per-function cache (`0.30 ms` on cache hit) |
| T3 Atomic slot patch | `0.0013 ms` | <0.1% | `AtomicUsize::store` into warm `dlopen` runner (0 linker / codesign calls) |
| T3 Call-graph-scoped tests | `0.033 ms` | <0.1% | Runs 8 impacted tests across 6 crates, skips 3 unrelated tests |
| CLI spawn + Unix socket IPC | `~4.0 ms` | 8.3% | Newline-delimited JSON over `/tmp/carnage-<hash>.sock` |

Sustained throughput: **20.57 edits/sec** without a cold daemon restart.

## 4. Historical Snapshot: Normal Rust vs Blood 0.0.24 vs `carnage`

> For current matched `blood 0.0.26` comparisons on identical fixtures (`1brc`, `wasm32`, `scheduler-eval`, `rbench`, and the 8 `blood-lang.org` examples), see [benchmarks/blood/README.md](../benchmarks/blood/README.md) and [docs/comparisons/blood-parity.md](comparisons/blood-parity.md).

All three toolchains (`rustc 1.101.0` / `1.103.0-nightly`, `blood 0.0.24` `macos-arm64`, and `carnage`) were run on the same Apple M5 Ultra on 50 MiB SIMD byte scan, 1,000,000-row `Star` -> `StarSoA` pack, and the 11-test `bench-ws` scoring fixture:

| Workload | Normal Rust (`cargo`) | Blood (`blood 0.0.24`) | `carnage` | Notes |
|---|---:|---:|---:|---|
| **1-line body edit -> `check` (`bench-ws` / 1-file Blood, p50 / p95)** | 341.32 ms / 2,863.97 ms | **22.96 ms** / 107.08 ms | 48.37 ms / 50.35 ms *(stable daemon)* | Separate fixtures: `bench-ws` has 6 Rust crates; Blood is 1 file. (On 10-crate `ripgrep`, `carnage-driver` checked in 12.27 ms p50.) |
| **1-line body edit -> `test` (p50 / p95)** | 1,321.12 ms / 1,338.48 ms | 202.09 ms / 1,824.52 ms | **48.02 ms** / **50.40 ms** | Both run 8 impacted tests & skip/cache 3 (**4.21×** faster p50, **36×** faster p95) |
| **50 MiB SIMD byte scan (`--release`)** | **0.534 ms** (**91.4 GiB/s**) | 0.592 ms (82.5 GiB/s) | **0.534 ms** (**91.4 GiB/s**) | Identical 50 MiB buffer, worst-case needle at byte 52,428,799 |
| **1M-row `Star` -> `StarSoA` pack (`--release`)** | 0.934 ms | **0.701 ms** | 0.934 ms | `StarSoA::with_capacity(1_000_000)` vs Blood `@derive(Copy, std.SoA)` |
| **Airlock BFS model check** *(native fn)* | **0.498 µs** | `verify.Model` unbound in 0.0.24 | **0.498 µs** | [examples/src/airlock.rs](../examples/src/airlock.rs) |
| **Vault property test + 3-step shrink** | **0.347 µs** *(native fn)* | 44.15 ms *(whole-VM `test_run`)* | **0.347 µs** *(native fn)* | Different timing boundaries (native call vs Blood VM test harness) |
| **Deterministic concurrency (4 scenarios)** | **2.5 ns** *(native fn)* | 286.29 ms *(whole-VM `test_run`)* | **2.5 ns** *(native fn)* | Different timing boundaries (native call vs Blood VM test harness) |

## 5. Full Gap, Hole & Production Comparison Report

### 5.1 Signature Edits: Rust vs Blood vs `carnage`

| Edit Type | Normal Rust (`cargo`) | Blood 0.0.24 | `carnage` | Winner / Gap |
|---|---:|---:|---:|---|
| **Breaking signature edit (`bench-ws`)** | 222.7 ms | **21.9 ms** | 242.6 ms *(fallback)* | **Blood (10.2×)** — definition-level caching; `carnage` fails closed to `cargo` |
| **Unused `pub fn` (internal Rust workspace, 17 crates)** | 2,800 ms | n/a | **430 ms** *(daemon `SymbolIndex`)* | **`carnage` (6.5×)** — scopes to defining crate only, 0 false greens on re-exports |
| **Unused `pub fn` (`tokio`, 503 files)** | 2,495 ms | n/a | **1,106 ms** *(one-shot)* | **`carnage` (2.26×)** |
| **Generics / `const` / `async` / `impl Trait`** | 77.6–116.5 ms | **15.7 ms** | 77.6–116.5 ms *(fallback)* | **Blood (5–7×)** — Rust leaks these bodies into `.rmeta` |

### 5.2 Production Workspaces (Internal Rust Workspace & `starlift`)

| Workspace | Workload | Baseline | `carnage` | Speedup / Result |
|---|---|---:|---:|---|
| **Internal Rust workspace** (17 crates, 281 files) | Warm fn-body `check` (`label::check_target_name`) | 2,800 ms | **60–96 ms** | **30×–46×** (`E0308` caught in 96.5 ms) |
| **Internal Rust workspace** (17 crates) | Live Cranelift JIT `test` (`crates/ladder`) | 11,460 ms | **69–129 ms** | **128.6×** (0 false greens) |
| **Internal Rust workspace** (17 crates) | Live Cranelift JIT `test` (`crates/label`, `#![forbid(unsafe_code)]`) | 404.9 ms | **51.5–66.8 ms** | **7.9×** (`rc=101` on bug) |
| **`starlift`** (50+ crates, Bazel RBE) | `carnage header` `.rmeta` (`starlift-common`, `-Dwarnings`) | 180 ms *(hash changes)* | **130 ms** *(identical SHA-256)* | **1.38×** + **100% RBE early cutoff** (39 downstream crates skipped) |
| **`starlift`** (RBE `linux_amd64_node`) | Bzlmod `@carnage//crates/carnage:carnage_header_test` | n/a | **36/36 PASS in 0.4 s** | Hermetic Bazel sandbox verified |
| **SVH Turbine (`a -> b -> c`)** | `CARNAGE_TURBINE_SVH=1 carnage_header -- carnage-driver` | Recompiles `b` (`E0460`) | **41.4 ms `liba.rlib`** *(0 `E0460`)* | Downstream `libb.rlib` untouched (`OUT=51 -> 75`); signature edit enforces `E0460` |
| **`fixtures/bench-ws`** (6 crates, 11 tests) | Live `#[test]`-only edit (`daemon-test-only`) | 1,538.9 ms *(11 run)* | **353.7 ms** *(1 run, 10 cached)* | **4.35×**; injected assertion failure rejected in 343.9 ms |

### 5.3 Known Gaps & Holes (Honest Inventory)

1. **Breaking signature & trait edits:** Blood (21.9 ms) still beats `carnage` (242.6 ms fallback) by ~10× because `rustc` has no definition-granular query cache across invocations.
2. **Generics, `const fn`, `async fn`, `#[inline]`, `impl Trait`:** `carnage` intentionally fails closed to `cargo` (same speed as normal Rust) so it never produces false greens. Workaround: extract hot logic into concrete `*_inner` helpers.
3. **Monolithic crates (`tokio`, 503 files):** Even with `carnage-driver` (`typeck + borrowck` = 5.30 ms), `rustc`'s serial parse + macro-expand + resolve phase costs ~183 ms. Workaround: split monolithic crates.
4. **Cold builds (`target/` clean):** `carnage` adds ~5% one-time flag-capture overhead on the first cold run; real cold-build wins require `sccache`, `lld`/`mold`, or Bazel RBE.
5. **Non-`pub` private items in `carnage header`:** Stripping `#[cfg(test)]`, unreferenced private `fn`s, and unreferenced private inline `mod`s is now shipped (`7e2ba38`, failing closed on `const _: () = { impl ... }`, proc-macro attrs, and TAITs). Interface-derived `CARNAGE_SVH_HEX` (hashing `.rs` interfaces, assets, flags, and `--extern` digests) and compiler `tcx` call-graph enrichment (`query_graph`) are also shipped.
6. **Warm `carnage test` on `ripgrep`/`clap`/`ratatui`/`tokio`:** `oss_bench` currently measures `cargo test --workspace --lib` as baseline; daemon `hot_runner` test numbers are measured on `bench-ws` (48.02–56.50 ms) and a 17-crate internal Rust workspace (51.5–129 ms), not yet across all 4 OSS repos.

## Reproduce

```bash
cargo test --workspace
cargo build --release
cargo run --release --bin bench -- all
cargo run --release --bin blood_bench
cargo run --release --bin blood_examples_bench
```

See [benchmarks/blood/README.md](../benchmarks/blood/README.md) for the full 3-way Rust vs Blood `0.0.26` vs `carnage` breakdown across all four `anomalyco/blood` benchmark suites (`1brc`, `wasm`, `scheduler-eval`, `rbench`).
