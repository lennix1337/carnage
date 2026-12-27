<h1 align="center">bloody-rust</h1>

<p align="center">
  Inspired by <a href="https://blood-lang.org/">Blood</a>, I wanted to understand how it was so fast — and what could be brought back to Rust proper without losing what makes Rust good. <strong>This project is that exploration.</strong>
</p>

---

## How Blood Is So Fast

Running `blood 0.0.24` side-by-side with `cargo` isolates four mechanisms behind Blood's inner-loop speed:

1. **Per-definition incremental queries (`query-v2`).** Edit one private function body in Blood and it re-checks only that definition (**22.96 ms**), instead of invalidating crate-level `.rmeta` and cascading across the workspace (**341–1,196 ms** in Cargo).
2. **Explicit boundary annotations.** Requiring suffixes on ambiguous literals (`2i64`) and explicit effect signatures (`needs { ... } fails { ... }`) prevents type-inference cascades across bodies.
3. **Call-graph-cached test runs.** On our 11-test benchmark, editing `compute_score_inner` causes Blood to print `picked=11 executed=8 cached=3` (**202.09 ms**), while Cargo re-links and re-runs all 11 tests plus doc-tests (**1,321.12 ms**, `+3.13 MB` on disk).
4. **Data-oriented primitives in `std`.** Built-in `@derive(std.SoA)`, `std.simd.u8x32`, 1-byte `Option<Month>` niche refinements, and virtual-time effect handlers keep both metadata and runtime loops lean.

---

## Bringing It Back to Rust

Measured head-to-head on an Apple M5 Ultra against **Normal Rust (`cargo`)** and **Blood (`blood 0.0.24`)** — see [docs/benchmarks.md](docs/benchmarks.md) for full logs and `rustc` pass profiles.

### T0 — The Hardware Floor (Why Cargo Takes 1,321 ms)

Reading every `.rs` file in a 6-crate workspace takes **0.09 ms**. Spawning a process takes **5.3 ms**. Yet a 1-line edit inside a private function body takes **341 ms** to check and **1,321 ms** to test (`+3.13 MB/edit`) because Cargo invalidates `.rmeta`, cascades across downstream crates, re-runs LLVM, and re-links + codesigns every test binary.

| `fixtures/bench-ws` (6 crates, 11 tests) | Normal Rust (`cargo`) | Blood (`blood 0.0.24`) | Hardware Floor |
|---|---:|---:|---:|
| 1-line body edit → `check` (p50) | 341.32 ms | 22.96 ms | 0.09 ms I/O · 5.3 ms spawn |
| 1-line body edit → `test` (p50) | 1,321.12 ms | 202.09 ms | +3.13 MB/edit disk churn |

### T1 — Body-Only Interface Hash Gate

Parse only modified `.rs` files with `syn`, split a BLAKE3 `interface_hash` from private function and inherent-method body hashes ([gate.rs](crates/brs/src/gate.rs)), and replay exact `rustc` flags captured via `RUSTC_WORKSPACE_WRAPPER` ([check.rs](crates/brs/src/check.rs)) into a scratch `.rmeta` with an isolated `-C incremental` cache. Downstream crates never see an `.rmeta` change.

- **Works on stable Rust** across real OSS workspaces with external crates, proc macros, and `build.rs` — **5.9×–9.4×** faster than Cargo with **0 false-green passes**.
- **Fails closed** to full `cargo` on any edit to signatures, `pub` items, `impl Trait` / RPIT, `const fn`, `async fn`, `unsafe fn`, generics, `#[inline]`, macros, nested `impl` / `pub` items, or syntax errors ([docs/soundness.md](docs/soundness.md)).

| Workspace (1-line body edit → `check` p50) | Normal Rust (`cargo`) | Blood (`blood 0.0.24`) | `bloody-rust` (stable) | Speedup |
|---|---:|---:|---:|---:|
| `fixtures/bench-ws` (6 crates, 5 rdeps skipped) | 341.32 ms | 22.96 ms *(1 file)* | **48.37 ms** | **7.1×** vs Cargo |
| `BurntSushi/ripgrep` (`globset`, 4 rdeps skipped) | 305.88 ms | — | **51.96 ms** | **5.9×** vs Cargo |
| `clap-rs/clap` (`clap_lex`, 6 rdeps skipped) | 420.29 ms | — | **44.96 ms** | **9.4×** vs Cargo |
| `ratatui/ratatui` (`ratatui-core`, 44 rdeps skipped) | 1,195.90 ms | — | **177.82 ms** | **6.7×** vs Cargo |

### T2 & T3 — Resident Daemon, Cranelift Cache, and Atomic Hot-Patching

Keep workspace metadata, file stamps, call graph, and a `cranelift-jit` per-function AArch64 cache resident in RAM (~8 MB RSS) inside `brs daemon` ([daemon.rs](crates/brs/src/daemon.rs), [cranelift_cache.rs](crates/brs/src/cranelift_cache.rs)). Compile a shadow test-runner dylib once per interface change ([hot_runner.rs](crates/brs/src/hot_runner.rs)).

On a body edit, `brs test` verifies soundness with real `rustc`, JIT-compiles only the changed function (**0.41 ms**), atomically writes its pointer into the dispatch slot (**1.3 µs**), and runs only call-graph-impacted tests (**33 µs**).

- **Eliminates** LLVM codegen, `ld_prime` linking, and macOS codesigning — **4.21× faster** than `blood test` at p50 (**36×** at p95) and **27.5× faster** than `cargo test --workspace`, with **0.00 KB/edit** disk growth.
- **Current scope:** Cranelift lowering handles `(i64, ...) → i64` bodies and falls back to `cargo test` for richer signatures (generalizing via MIR → `cg_clif` is next).

| 11-Test Suite (8 impacted, 3 unrelated skipped/cached) | Normal Rust (`cargo`) | Blood (`blood 0.0.24`) | `bloody-rust` (`brs test`) |
|---|---:|---:|---:|
| **1-line body edit → `test` p50** | 1,321.12 ms | 202.09 ms | **48.02 ms** *(4.21× vs Blood · 27.5× vs Cargo)* |
| **1-line body edit → `test` p95** | 1,338.48 ms | 1,824.52 ms | **50.40 ms** *(36× vs Blood)* |
| **Disk growth per edit** | +3,130 KB | — | **0.00 KB** |

### T4 — Breaking the Single-Crate `rustc` Wall (`brs-driver`)

Profiling 503-file `tokio` with `rustc -Z time-passes` revealed why subprocess `rustc` stalled at ~400 ms: `expand_crate` (119 ms), unused `generate_crate_metadata` (82 ms), `resolve_crate` (45 ms), `coherence` (38 ms), and incremental cache persistence (38 ms) — while actual `typeck + mir_borrowck` of the edited body was **5.3 ms**.

`brs-driver` ([crates/brs-driver/](crates/brs-driver/)) is an optional resident nightly `rustc_driver` worker that keeps `librustc_driver` mapped in RAM, installs a RAM-cached `StubbingFileLoader` ([stub.rs](crates/brs-driver/src/stub.rs)) replacing unchanged concrete sibling bodies with `{ loop {} }` (preserving `const`, `async`, RPIT, and macros verbatim), runs `tcx.typeck(def_id)` + `tcx.mir_borrowck(def_id)` on only the edited `LocalDefId`, and returns `Compilation::Stop`.

- **Cuts `ripgrep` to 12.27 ms** (**1.87× faster** than Blood's 1-file check, **46.9× faster** than Cargo) and **cuts 503-file `tokio` to 188.13 ms** (**5.44× faster**), catching both type and borrow-checker errors.
- **Requires** nightly `rustc-dev` matching the workspace toolchain; `brs daemon` auto-detects it and falls back cleanly to stable `rustc`.

| Nightly Check (1-line body edit) | Normal Rust (`cargo +nightly`) | Blood (`blood 0.0.24`) | `bloody-rust` (`brs-driver`) |
|---|---:|---:|---:|
| **`BurntSushi/ripgrep`** (`globset`, 10 crates) | 575.94 ms | 22.96 ms *(1 file)* | **12.27 ms** *(0.77 ms typeck+borrowck)* |
| **`tokio-rs/tokio`** (`tokio`, 503 files, all features) | 1,022.99 ms | — | **188.13 ms** *(5.30 ms typeck+borrowck)* |

---

## Blood-lang Parity: All 12 Official Examples in Safe Rust

I lifted all 11 official `.blood` examples from [blood-lang.org](https://blood-lang.org/) into [examples/blood/](examples/blood/), wrote safe Rust counterparts in [examples/src/](examples/src/), and benchmarked every runnable example 3-way with [scripts/bench_3way.py](scripts/bench_3way.py) ([full catalog](docs/blood-parity.md)):

| Official `blood-lang.org` Example (1-line edit → `check`) | Normal Rust (`cargo`) | Blood (`blood 0.0.24`) | `bloody-rust` (`brs-driver`) | vs Blood |
|---|---:|---:|---:|---:|
| **`orbit`** (CLI + `Stdio`/`Env` effects) | 122.13 ms | 36.20 ms | **11.57 ms** | **3.13×** |
| **`derive-soa`** (`Star` → `StarSoA` columns) | 123.87 ms | 24.44 ms | **11.03 ms** | **2.22×** |
| **`derive-json`** (`rename` + `omit_empty`) | 121.73 ms | 24.47 ms | **12.57 ms** | **1.95×** |
| **`derive-cli`** (short, long, default flags) | 126.94 ms | 42.14 ms | **12.79 ms** | **3.29×** |
| **`examples`** (`SimFs` EIO + NEON SIMD) | 127.09 ms | 29.39 ms | **12.53 ms** | **2.35×** |
| **`concurrency`** (`all` / `race` / `race_ok` / `scope`) | 168.66 ms | 30.23 ms | **15.64 ms** | **1.93×** |
| **`incremental`** (call-graph pricing tests) | 127.82 ms | 28.52 ms | **15.37 ms** | **1.86×** |
| **`refinements`** (1-byte `Option<Month>` niche) | 157.54 ms | 23.63 ms | **13.09 ms** | **1.81×** |

### Runtime Compute (`--release`, Apple M5 Ultra)

| Workload | Normal Rust / `bloody-rust` | Blood (`blood 0.0.24`) | Source |
|---|---:|---:|---|
| **50 MB SIMD byte scan** | **0.534 ms** (**91.4 GB/s**) | 0.592 ms *(82.5 GB/s)* | [effects_and_simd.rs](examples/src/effects_and_simd.rs) |
| **1M-row `Star` → `SoA` pack** | 0.934 ms | **0.701 ms** | [derive_soa.rs](examples/src/derive_soa.rs) |
| **Airlock BFS model check** | **0.50 µs** | Built-in `verify.Model` | [airlock.rs](examples/src/airlock.rs) |
| **Vault property test + 3-step shrink** | **0.35 µs** | Built-in `std.Tape` | [shrinking.rs](examples/src/shrinking.rs) |

---

## How to Use These Learnings in Your Rust Code

1. **Keep leaf crates small and private helpers non-generic and non-`#[inline]`.** Focused crates shrink `expand_crate` linearly and let interface gates skip downstream `.rmeta` cascades.
2. **Use `#[repr(u8)]` enums with `const` size assertions for refined domains.** You get Blood's 1-byte `Option<Month>` niche packing and exhaustive `match` with zero runtime overhead ([refinements.rs](examples/src/refinements.rs)).
3. **Model side effects as zero-cost traits (`Fs`, `Clock`, `Stdio`).** Monomorphized capability traits give you Blood's fault-injecting `SimFs` and deterministic virtual-time tests with zero dynamic dispatch ([effects_and_simd.rs](examples/src/effects_and_simd.rs), [concurrency.rs](examples/src/concurrency.rs)).
4. **Run `brs` on your workspace** for sub-50 ms body-only checks on stable Rust and ~12 ms targeted checks on nightly.

---

## Quick Start

```bash
git clone git@github.com:stefanpenner/bloody-rust.git
cd bloody-rust

# Optional: enable the 12 ms nightly brs-driver fast path
rustup toolchain install nightly --profile minimal --component rustc-dev

# Install `brs` (+ `brs-driver` if nightly is installed) to ~/.local/bin
./scripts/install.sh
brs doctor
```

Run `brs` on any Cargo workspace:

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

**Further reading:** [Benchmarks & `rustc` Profiles](docs/benchmarks.md) · [Soundness & TCB](docs/soundness.md) · [All 12 Blood-lang Parity Examples](docs/blood-parity.md)
