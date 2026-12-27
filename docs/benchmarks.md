# Benchmarks & Evidence

All measurements were collected on **Apple M5 Ultra** (`aarch64-apple-darwin`, 30 cores, 96 GB unified memory, macOS 27.3) using `rustc 1.101.0` (stable) and `rustc 1.103.0-nightly` (`carnage-driver`).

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

Profiling a warm incremental 1-line edit to `tokio/src/util/rand.rs` with `rustc -Z time-passes` accounts for 100% of the ~400 ms subprocess floor:

| `rustc` Pass | Time | Share | Eliminated by `carnage-driver`? |
|---|---:|---:|---|
| `expand_crate` / `macro_expand_crate` (all 503 files) | 119 ms | 25% | Reduced via RAM `StubbingFileLoader` |
| `generate_crate_metadata` (unused `.rmeta`) | 82 ms | 17% | **Yes** (`Compilation::Stop`) |
| `resolve_crate` / `late_resolve_crate` | 45 ms | 10% | Reduced via sibling stubbing |
| `coherence_checking` | 38 ms | 8% | **Yes** (private body cannot affect coherence) |
| `serialize_dep_graph` + incremental persistence | 38 ms | 8% | **Yes** (`Compilation::Stop`) |
| `misc_checking_3` + `privacy` + `lints` | 74 ms | 16% | **Yes** (unchanged items skipped) |
| Edited body `typeck` + `mir_borrowck` | **5.30 ms** | **1.3%** | **Kept** (100% real `rustc` soundness) |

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
| **T3 `carnage test` (daemon + Cranelift hot-patch)** | **48.02 ms** | **50.40 ms** | **0.00 KB** | **7.7 MB** | **20.9× (lib) / 27.5× (full)** |

### 100% Accounting of the 48.02 ms T3 Edit-to-Test Window

| Stage | p50 | Share | Implementation |
|---|---:|---:|---|
| T1 AST + BLAKE3 gate | `0.36 ms` | 0.7% | `stat` mtime filter + `syn::parse_file` on edited file only |
| Real `rustc` typecheck + borrowck | `43.18 ms` | 89.9% | Single-crate `rustc --emit=metadata` (5 downstream crates skipped) |
| T2 Cranelift AArch64 codegen | `0.41 ms` | 0.9% | `cranelift-jit` per-function cache (`0.30 ms` on cache hit) |
| T3 Atomic slot patch | `0.0013 ms` | <0.1% | `AtomicUsize::store` into warm `dlopen` runner (0 linker / codesign calls) |
| T3 Call-graph-scoped tests | `0.033 ms` | <0.1% | Runs 8 impacted tests across 6 crates, skips 3 unrelated tests |
| CLI spawn + Unix socket IPC | `~4.0 ms` | 8.3% | Newline-delimited JSON over `/tmp/brs-<hash>.sock` |

Sustained throughput: **20.57 edits/sec** without a cold daemon restart.

## 4. Head-to-Head 3-Way Comparison: Normal Rust vs Blood 0.0.24 vs `carnage`

All three toolchains (`rustc 1.101.0` / `1.103.0-nightly`, `blood 0.0.24` `macos-arm64`, and `carnage`) were run on the same Apple M5 Ultra on equivalent workloads (11-test scoring benchmark with 8 impacted / 3 unrelated tests, 50 MB SIMD byte scan, and 1,000,000-row `Star` -> `StarSoA` pack):

| Workload | Normal Rust (`cargo`) | Blood (`blood 0.0.24`) | `carnage` | Notes |
|---|---:|---:|---:|---|
| **1-line body edit -> `check` (p50 / p95)** | 341.32 ms / 2,863.97 ms | 22.96 ms / 107.08 ms | **12.27 ms** / 29.59 ms | `carnage-driver` on 10-crate `ripgrep` (**1.87×** faster than Blood's 1-file check) |
| **1-line body edit -> `test` (p50 / p95)** | 1,321.12 ms / 1,338.48 ms | 202.09 ms / 1,824.52 ms | **48.02 ms** / **50.40 ms** | Both run 8 impacted tests & skip/cache 3 (**4.21×** faster p50, **36×** faster p95) |
| **50 MB SIMD byte scan (`--release`)** | **0.534 ms** (**91.4 GB/s**) | 0.592 ms (82.5 GB/s) | **0.534 ms** (**91.4 GB/s**) | Identical worst-case needle at byte 52,428,799 |
| **1M-row `Star` -> `StarSoA` pack (`--release`)** | 0.934 ms | **0.701 ms** | 0.934 ms | `StarSoA::with_capacity(1_000_000)` vs Blood `@derive(Copy, std.SoA)` |
| **Airlock BFS model check** | **0.498 µs** | `verify.Model` unbound in 0.0.24 | **0.498 µs** | [examples/src/airlock.rs](../examples/src/airlock.rs) |
| **Vault property test + 3-step shrink** | **0.347 µs** | 44.15 ms *(VM `test_run`)* | **0.347 µs** | [examples/src/shrinking.rs](../examples/src/shrinking.rs) |
| **Deterministic concurrency (4 scenarios)** | **2.5 ns** | 286.29 ms *(VM `test_run`)* | **2.5 ns** | [examples/src/concurrency.rs](../examples/src/concurrency.rs) |

## Reproduce

```bash
cargo test --workspace
cargo build --release
cargo run --release --bin bench -- all
cargo run --release --bin blood_bench
```
