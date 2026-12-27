<h1 align="center">bloody-rust</h1>

<p align="center">
  Inspired by <a href="https://blood-lang.org/">Blood</a>, I wanted to understand how it was so fast — and what could be brought back to Rust proper without losing what makes Rust good. <strong>This project is that exploration.</strong>
</p>

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/pipeline-dark.svg">
    <source media="(prefers-color-scheme: light)" srcset="docs/pipeline-light.svg">
    <img alt="bloody-rust 4-stage pipeline: T1 AST/BLAKE3 interface gate, T4 resident rustc_driver typeck and borrowck, T2 Cranelift AArch64 memoized cache, and T3 atomic slot patch with call-graph-scoped tests" src="docs/pipeline-light.svg" width="1060">
  </picture>
</p>

---

## The Question

Blood shows what an edit-check-test loop feels like when the compiler isolates function bodies, caches per-function work, and runs only impacted tests. Rust already has memory safety without a GC, native SIMD, zero-cost abstractions, and a battle-tested ecosystem — its main pain point is inner-loop latency.

Starting from the irreducible core, I climbed a 5-step tech tree to see how far standard Rust can go while staying **100% real, sound Rust**. Every step was measured head-to-head on an Apple M5 Ultra against **Normal Rust (`cargo`)** and **Blood (`blood 0.0.24`)**. Full logs and profiles live in **[docs/benchmarks.md](docs/benchmarks.md)**.

---

## The Tech Tree (Step by Step)

### T0 — The Floor: Where Cargo Actually Spends 1,321 ms

Reading every `.rs` file in a 6-crate workspace takes **0.09 ms**. Spawning a process takes **5.3 ms**. Yet a 1-line edit inside a private function body takes **341 ms** to check and **1,321 ms** to test (`+3.13 MB/edit` disk churn) because Cargo invalidates `.rmeta`, cascades across downstream crates, re-runs LLVM, and re-links + ad-hoc codesigns every test binary.

| Baseline (`fixtures/bench-ws`, 6 crates, 11 tests) | Normal Rust (`cargo`) | Blood (`blood 0.0.24`) | Hardware Floor |
|---|---:|---:|---:|
| 1-line private body edit -> `check` (p50) | 341.32 ms | 22.96 ms | 0.09 ms I/O · 5.3 ms spawn |
| 1-line private body edit -> `test` (p50) | 1,321.12 ms | 202.09 ms | +3.13 MB/edit disk in Cargo |

---

### T1 — Body-Only Interface Hash Gate

**Idea:** Parse only modified `.rs` files with `syn`, split a BLAKE3 `interface_hash` from private function/method body hashes ([gate.rs](crates/brs/src/gate.rs)), and replay the exact `rustc` flags captured via `RUSTC_WORKSPACE_WRAPPER` ([check.rs](crates/brs/src/check.rs)) into a scratch `.rmeta` with an isolated `-C incremental` cache. Downstream crates never see an `.rmeta` timestamp change.

- **Pros:** Works on **stable Rust** and real OSS workspaces with external deps, proc macros, and `build.rs`. Cuts `check` by **5.9×–9.4×** on multi-crate repos (`clap`, `ripgrep`, 45-crate `ratatui`) with **0 false-green passes**.
- **Soundness boundary:** Fails closed to full `cargo` on any edit to signatures, `pub` items, `impl Trait`/RPIT, `const fn`, `async fn`, `unsafe fn`, generics, `#[inline]`, macros, nested `impl`/`pub` items, or syntax errors ([docs/soundness.md](docs/soundness.md)).

| Workspace (1-line private body edit -> `check` p50) | Normal Rust (`cargo`) | Blood (`blood 0.0.24`) | `bloody-rust` T1/T2 (stable) |
|---|---:|---:|---:|
| `fixtures/bench-ws` (6 crates, 5 rdeps skipped) | 341.32 ms | 22.96 ms *(1 file)* | **48.37 ms** *(7.1× vs Cargo)* |
| `BurntSushi/ripgrep` (`globset`, 4 rdeps skipped) | 305.88 ms | — | **51.96 ms** *(5.9× vs Cargo)* |
| `clap-rs/clap` (`clap_lex`, 6 rdeps skipped) | 420.29 ms | — | **44.96 ms** *(9.4× vs Cargo)* |
| `ratatui/ratatui` (`ratatui-core`, 44 rdeps skipped) | 1,195.90 ms | — | **177.82 ms** *(6.7× vs Cargo)* |

---

### T2 & T3 — Resident Daemon + Cranelift Cache + Atomic Hot-Patch Tests

**Idea:** Keep workspace metadata, mtime stamps, call graph, and a `cranelift-jit` per-function AArch64 cache resident in RAM (~8 MB RSS) inside `brs daemon` ([daemon.rs](crates/brs/src/daemon.rs), [cranelift_cache.rs](crates/brs/src/cranelift_cache.rs)). Compile a shadow test-runner dylib once per interface change ([hot_runner.rs](crates/brs/src/hot_runner.rs)). On a body edit: verify soundness with real `rustc`, JIT-compile only the changed function (`0.41 ms`), atomically store its pointer into the dispatch slot (`1.3 µs`), and run only call-graph-impacted tests (`33 µs`).

- **Pros:** Eliminates LLVM codegen, `ld_prime` linking, and macOS codesigning on body edits. **4.21× faster** than `blood test` on p50 (**36×** faster on p95) and **27.5×** faster than `cargo test --workspace`, with **0.00 KB/edit** disk growth.
- **Tradeoff:** Cranelift lowering currently covers `(i64, ...) -> i64` bodies and falls back to `cargo test` for richer signatures (generalizing via MIR -> `cg_clif` is the next frontier).

| 11-Test Suite (8 impacted, 3 unrelated skipped/cached) | Normal Rust (`cargo`) | Blood (`blood 0.0.24`) | `bloody-rust` T3 (`brs test`) |
|---|---:|---:|---:|
| **1-line body edit -> `test` p50** | 1,321.12 ms | 202.09 ms | **48.02 ms** (**4.21×** vs Blood · **27.5×** vs Cargo) |
| **1-line body edit -> `test` p95** | 1,338.48 ms | 1,824.52 ms | **50.40 ms** (**36×** vs Blood) |
| **Disk growth per edit** | +3,130 KB | — | **0.00 KB** |

---

### T4 — Breaking the Single-Crate `rustc` Wall (`brs-driver`)

Profiling 503-file `tokio` with `rustc -Z time-passes` revealed why subprocess `rustc` stalled at ~400 ms: `expand_crate` (119 ms), unused `generate_crate_metadata` (82 ms), `resolve_crate` (45 ms), `coherence` (38 ms), and incremental cache persistence (38 ms) — while actual `typeck + mir_borrowck` of the edited body was only **5.3 ms**.

**Idea:** Build an optional resident nightly `rustc_driver` worker ([crates/brs-driver/](crates/brs-driver/)) that keeps `librustc_driver` mapped in RAM, installs a RAM-cached `StubbingFileLoader` ([stub.rs](crates/brs-driver/src/stub.rs)) replacing unchanged concrete sibling bodies with `{ loop {} }` (preserving `const`, `async`, RPIT, and macros verbatim), runs `tcx.typeck(def_id)` + `tcx.mir_borrowck(def_id)` on only the edited `LocalDefId`, and returns `Compilation::Stop`.

- **Pros:** Cuts `ripgrep` to **12.27 ms** (**1.87×** faster than Blood's 1-file check, **46.9×** faster than Cargo) and cuts 503-file `tokio` from **1,023 ms** to **188.1 ms** (**5.44×** faster) while catching both type and borrow-checker errors.
- **Tradeoff:** Requires nightly `rustc-dev` matching the workspace toolchain; `brs daemon` auto-detects it and falls back cleanly to stable `rustc`.

| Nightly Check (1-line private body edit) | Normal Rust (`cargo +nightly`) | Blood (`blood 0.0.24`) | `bloody-rust` T4 (`brs-driver`) |
|---|---:|---:|---:|
| **`BurntSushi/ripgrep`** (`globset`, 10 crates) | 575.94 ms | 22.96 ms *(1 file)* | **12.27 ms** (`typeck+borrowck` 0.77 ms) |
| **`tokio-rs/tokio`** (`tokio`, 503 files, all features) | 1,022.99 ms | — | **188.13 ms** (`typeck+borrowck` 5.30 ms) |

---

## Bringing Blood's Language Patterns Back to Rust

Beyond compiler speed, I lifted all 11 official `.blood` examples from [blood-lang.org](https://blood-lang.org/) into [examples/blood/](examples/blood/), wrote safe Rust counterparts in [examples/src/](examples/src/), and ran an executable 3-way benchmark ([scripts/bench_3way.py](scripts/bench_3way.py)) on every runnable example (**[docs/blood-parity.md](docs/blood-parity.md)**):

| Official `blood-lang.org` Example (1-line edit -> `check`) | Normal Rust (`cargo`) | Blood (`blood 0.0.24`) | `bloody-rust` (`brs-driver`) | vs Blood |
|---|---:|---:|---:|---:|
| **`orbit`** (CLI + `Stdio`/`Env` effects) | 122.13 ms | 36.20 ms | **11.57 ms** | **3.13×** |
| **`derive-soa`** (`Star` -> `StarSoA` columns) | 123.87 ms | 24.44 ms | **11.03 ms** | **2.22×** |
| **`derive-json`** (`rename` + `omit_empty`) | 121.73 ms | 24.47 ms | **12.57 ms** | **1.95×** |
| **`derive-cli`** (short/long/default flags) | 126.94 ms | 42.14 ms | **12.79 ms** | **3.29×** |
| **`examples`** (`SimFs` EIO + **91.4 GB/s** NEON SIMD) | 127.09 ms | 29.39 ms | **12.53 ms** | **2.35×** |
| **`concurrency`** (`all`/`race`/`race_ok`/`scope`) | 168.66 ms | 30.23 ms | **15.64 ms** | **1.93×** |
| **`incremental`** (call-graph pricing tests) | 127.82 ms | 28.52 ms | **15.37 ms** | **1.86×** |
| **`refinements`** (1-byte `Option<Month>` niche) | 157.54 ms | 23.63 ms | **13.09 ms** | **1.81×** |

And on runtime compute (`--release`, Apple M5 Ultra): **50 MB SIMD scan** runs in **0.534 ms** (**91.4 GB/s**) in Rust vs **0.592 ms** (82.5 GB/s) in Blood; **1M-row `Star` -> `SoA` pack** runs in **0.934 ms** in Rust vs **0.701 ms** in Blood; `Airlock` BFS model check runs in **0.50 µs** and `Vault` property shrinking runs in **0.35 µs**.

---

## How to Use These Learnings in Your Rust Code

You can apply the architecture findings from this project to any Rust workspace today:

1. **Keep leaf crates small and private helpers non-generic / non-`#[inline]`.** Splitting a monolithic 500-file crate into focused crates cuts `expand_crate` linearly and lets interface gates skip downstream `.rmeta` cascades.
2. **Use `#[repr(u8)]` enums with `const` size assertions for refined domains.** You get Blood's 1-byte `Option<Month>` niche packing and exhaustive `match` with zero runtime checks or external crates ([refinements.rs](examples/src/refinements.rs)).
3. **Model side effects as zero-cost traits (`Fs`, `Clock`, `Stdio`).** Monomorphized capability traits give you Blood's fault-injecting `SimFs` and deterministic virtual-time tests with zero dynamic dispatch ([effects_and_simd.rs](examples/src/effects_and_simd.rs), [concurrency.rs](examples/src/concurrency.rs)).
4. **Run `brs` on your workspace** to get sub-50 ms body-only checks on stable Rust and ~12 ms targeted checks on nightly.

---

## Quick Start & Reproduce

```bash
git clone git@github.com:stefanpenner/bloody-rust.git
cd bloody-rust

# Optional: enable the 12 ms nightly brs-driver fast path
rustup toolchain install nightly --profile minimal --component rustc-dev

# Install `brs` (+ `brs-driver` if nightly is installed) to ~/.local/bin
./scripts/install.sh
brs doctor
```

Use `brs` on any Cargo workspace:

```bash
brs daemon -w /path/to/workspace &   # start resident worker
brs check  -w /path/to/workspace     # sub-second body-only check
brs test   -w /path/to/workspace     # Cranelift hot-patched, scoped tests
brs status -w /path/to/workspace     # inspect RSS, cache hits, driver status
brs stop   -w /path/to/workspace     # stop resident worker
```

Reproduce every test and benchmark:

```bash
cargo test --workspace               # 38 unit tests (brs + all 12 Blood parity examples)
python3 scripts/bench_all.py         # T0-T3 latency & soundness matrix on fixtures/bench-ws
python3 scripts/bench_3way.py        # 8-example 3-way Rust vs Blood vs bloody-rust benchmark
cargo run --release --bin blood_bench
```

**Deep dives:** [Benchmarks & `rustc` Profiles](docs/benchmarks.md) · [Soundness & TCB](docs/soundness.md) · [All 12 Blood-lang Parity Examples](docs/blood-parity.md)
