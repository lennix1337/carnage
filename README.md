<h1 align="center">bloody-rust</h1>

<p align="center">
  Inspired by <a href="https://blood-lang.org/">Blood</a>, I wanted to understand how it was so fast — and what could be brought back to Rust proper without losing what makes Rust good. <strong>This project is that exploration.</strong>
</p>

---

- [Why Blood Feels Instant](#why-blood-feels-instant)
- [Stopping the Crate Cascade](#stopping-the-crate-cascade)
- [Skipping the Linker](#skipping-the-linker)
- [Keeping `rustc` Resident](#keeping-rustc-resident)
- [Blood's Language Patterns in Safe Rust](#bloods-language-patterns-in-safe-rust)
- [Using These Ideas in Your Own Rust](#using-these-ideas-in-your-own-rust)
- [Quick Start](#quick-start)

---

## Why Blood Feels Instant

When you change one line inside a private function, almost nothing in your program actually changed. The function's signature is the same. Every caller still sees the same types. No downstream crate can observe the edit.

Blood builds its compiler around that fact. Its `query-v2` engine checks and caches individual definitions, and its test runner executes only the tests reachable from what changed.

Rust splits that work across two tools: **Cargo** orchestrates the workspace dependency graph and invokes **`rustc`** once per crate to parse, type-check, and compile it:

- **Cargo** invalidates a crate's `.rmeta` *(the compiled crate metadata—types, signatures, and trait impls—that downstream crates read instead of re-parsing source)* on any edit and cascades rebuilds and relinking across every downstream crate.
- **`rustc`** caches `typeck` and `mir_borrowck` queries incrementally, but still re-parses and macro-expands every file in the crate, re-encodes `.rmeta`, and persists its dependency graph on every run.

Measured on an Apple M5 Ultra against a 6-crate workspace with 11 tests ([full methodology and logs](docs/benchmarks.md)):

| 1-line edit inside a private function | Normal Rust (`cargo`) | Blood (`blood 0.0.24`) | Hardware Floor |
|---|---:|---:|---:|
| Edit → `check` (p50) | 341.32 ms | 22.96 ms | 0.09 ms file read · 5.3 ms spawn |
| Edit → `test` (p50) | 1,321.12 ms | 202.09 ms | +3.13 MB/edit disk churn in Cargo |

The question is how much of that gap is Rust's type system and borrow checker, and how much is repeated work around them. Profiling a 1-line edit with `rustc -Z time-passes` answers it directly:

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/time-breakdown-dark.svg">
    <source media="(prefers-color-scheme: light)" srcset="docs/time-breakdown-light.svg">
    <img alt="Donut chart of rustc -Z time-passes on a 1-line edit in 503-file tokio: 5.3 ms (1.3%) is actual typeck and borrowck of the edited body, while 98.7% is repeated work around it" src="docs/time-breakdown-light.svg" width="760">
  </picture>
</p>

- **Edited body `typeck + mir_borrowck` (5.3 ms — irreducible):** Type-checking and borrow-checking the function you actually changed. This is the real safety floor.
- **`expand_crate` (119 ms — eliminable):** Re-parsing and macro-expanding all 503 files in the crate, even though 502 did not change.
- **`generate_crate_metadata` (82 ms — eliminable):** Re-encoding `.rmeta` for downstream crates even though the crate's public interface did not change.
- **`misc checks, privacy, lints` (74 ms — eliminable):** Re-running crate-wide lints and privacy checks across unchanged items.
- **`resolve_crate` (45 ms — eliminable):** Re-resolving imports and module paths across all 503 files.
- **`coherence_checking` (38 ms — eliminable):** Re-verifying global trait-impl overlap, which a private function body cannot affect.
- **`serialize dep-graph & incremental cache` (38 ms — eliminable):** Persisting `rustc`'s on-disk query cache on every run.

The next three sections peel those eliminable layers away one by one.

---

## Stopping the Crate Cascade

The first step is separating a crate's public interface from its private function bodies.

`brs` parses only files whose mtime changed using `syn`, hashes the interface surface with BLAKE3, and hashes each eligible private function or inherent method body separately ([gate.rs](crates/brs/src/gate.rs)). When the interface hash matches, `brs` replays the exact `rustc` invocation captured via `RUSTC_WORKSPACE_WRAPPER` ([check.rs](crates/brs/src/check.rs)) into a scratch `.rmeta` with an isolated `-C incremental` cache. Downstream crates never see a changed artifact.

Any edit that could affect another crate — signatures, `pub` items, `impl Trait` / RPIT, `const fn`, `async fn`, `unsafe fn`, generics, `#[inline]`, macros, nested `impl` blocks, or syntax errors — fails closed to full `cargo` ([docs/soundness.md](docs/soundness.md)).

This works on **stable Rust** across real multi-crate workspaces with external dependencies, proc macros, and `build.rs`:

| Workspace (1-line private body edit → `check` p50) | Normal Rust (`cargo`) | Blood (`blood 0.0.24`) | `bloody-rust` (stable) | Speedup |
|---|---:|---:|---:|---:|
| `fixtures/bench-ws` (6 crates, 5 skipped) | 341.32 ms | 22.96 ms *(1 file)* | **48.37 ms** | **7.1×** |
| `BurntSushi/ripgrep` (`globset`, 4 skipped) | 305.88 ms | — | **51.96 ms** | **5.9×** |
| `clap-rs/clap` (`clap_lex`, 6 skipped) | 420.29 ms | — | **44.96 ms** | **9.4×** |
| `ratatui/ratatui` (`ratatui-core`, 44 skipped) | 1,195.90 ms | — | **177.82 ms** | **6.7×** |

---

## Skipping the Linker

Stopping the cascade cuts `check` to ~50 ms, but `cargo test` still takes over a second because every edit re-runs LLVM, `ld_prime`, and macOS ad-hoc codesigning for every test binary.

`brs daemon` keeps workspace metadata, the call graph, and a per-function `cranelift-jit` AArch64 cache in RAM (~8 MB RSS) ([daemon.rs](crates/brs/src/daemon.rs), [cranelift_cache.rs](crates/brs/src/cranelift_cache.rs)). Once per interface change, it builds a shadow test-runner dylib with atomic dispatch slots ([hot_runner.rs](crates/brs/src/hot_runner.rs)).

On a body edit, `brs test` verifies soundness with real `rustc`, JIT-compiles only the changed function (**0.41 ms**), patches its function pointer in place (**1.3 µs**), and runs only the tests reachable from that function (**33 µs**):

| 11-Test Suite (8 impacted, 3 unrelated skipped/cached) | Normal Rust (`cargo`) | Blood (`blood 0.0.24`) | `bloody-rust` (`brs test`) |
|---|---:|---:|---:|
| Edit → `test` p50 | 1,321.12 ms | 202.09 ms | **48.02 ms** *(4.21× vs Blood · 27.5× vs Cargo)* |
| Edit → `test` p95 | 1,338.48 ms | 1,824.52 ms | **50.40 ms** *(36× vs Blood)* |
| Disk growth per edit | +3,130 KB | — | **0.00 KB** |

*Current scope:* Cranelift lowering handles `(i64, ...) → i64` bodies and falls back to `cargo test` for richer signatures. Routing `rustc` MIR directly into `cg_clif` is the natural next step.

---

## Keeping `rustc` Resident

On a monolithic crate like 503-file `tokio`, isolating downstream crates is not enough: subprocess `rustc` still takes ~400 ms. Profiling with `rustc -Z time-passes` explains why: `expand_crate` (119 ms), unused `generate_crate_metadata` (82 ms), `resolve_crate` (45 ms), `coherence` (38 ms), and incremental cache serialization (38 ms) — while actual `typeck + mir_borrowck` of the edited body is **5.3 ms**.

`brs-driver` ([crates/brs-driver/](crates/brs-driver/)) is an optional resident nightly `rustc_driver` worker that keeps `librustc_driver` mapped in RAM. It installs a RAM-cached `StubbingFileLoader` ([stub.rs](crates/brs-driver/src/stub.rs)) that replaces unchanged concrete sibling bodies with `{ loop {} }` while preserving `const`, `async`, RPIT, and macros verbatim. It then runs `tcx.typeck(def_id)` and `tcx.mir_borrowck(def_id)` on only the edited `LocalDefId` and stops before metadata encoding.

| Nightly Check (1-line private body edit) | Normal Rust (`cargo +nightly`) | Blood (`blood 0.0.24`) | `bloody-rust` (`brs-driver`) |
|---|---:|---:|---:|
| `BurntSushi/ripgrep` (`globset`, 10 crates) | 575.94 ms | 22.96 ms *(1 file)* | **12.27 ms** *(0.77 ms typeck+borrowck)* |
| `tokio-rs/tokio` (`tokio`, 503 files, all features) | 1,022.99 ms | — | **188.13 ms** *(5.30 ms typeck+borrowck)* |

`brs-driver` requires nightly `rustc-dev` matching the workspace toolchain. On stable workspaces, `brs daemon` falls back to isolated `rustc` automatically.

---

## Blood's Language Patterns in Safe Rust

Speed is only half of Blood's appeal. Its homepage showcases data-oriented layouts, SIMD, typed effects, 1-byte refinement types, deterministic concurrency, model checking, and shrinking.

I copied all 11 official `.blood` examples from [blood-lang.org](https://blood-lang.org/) into [examples/blood/](examples/blood/), wrote safe Rust equivalents in [examples/src/](examples/src/), and benchmarked every runnable example 3-way with [scripts/bench_3way.py](scripts/bench_3way.py) ([full 12-example catalog](docs/blood-parity.md)):

| Official `blood-lang.org` Example (1-line edit → `check`) | Normal Rust (`cargo`) | Blood (`blood 0.0.24`) | `bloody-rust` (`brs-driver`) | vs Blood |
|---|---:|---:|---:|---:|
| `orbit` (CLI + `Stdio`/`Env` effects) | 122.13 ms | 36.20 ms | **11.57 ms** | **3.13×** |
| `derive-soa` (`Star` → `StarSoA` columns) | 123.87 ms | 24.44 ms | **11.03 ms** | **2.22×** |
| `derive-json` (`rename` + `omit_empty`) | 121.73 ms | 24.47 ms | **12.57 ms** | **1.95×** |
| `derive-cli` (short, long, default flags) | 126.94 ms | 42.14 ms | **12.79 ms** | **3.29×** |
| `examples` (`SimFs` EIO + NEON SIMD) | 127.09 ms | 29.39 ms | **12.53 ms** | **2.35×** |
| `concurrency` (`all` / `race` / `race_ok` / `scope`) | 168.66 ms | 30.23 ms | **15.64 ms** | **1.93×** |
| `incremental` (call-graph pricing tests) | 127.82 ms | 28.52 ms | **15.37 ms** | **1.86×** |
| `refinements` (1-byte `Option<Month>` niche) | 157.54 ms | 23.63 ms | **13.09 ms** | **1.81×** |

### Runtime Compute (`--release`, Apple M5 Ultra)

| Workload | Normal Rust / `bloody-rust` | Blood (`blood 0.0.24`) | Source |
|---|---:|---:|---|
| 50 MB SIMD byte scan | **0.534 ms** (**91.4 GB/s**) | 0.592 ms *(82.5 GB/s)* | [effects_and_simd.rs](examples/src/effects_and_simd.rs) |
| 1M-row `Star` → `SoA` pack | 0.934 ms | **0.701 ms** | [derive_soa.rs](examples/src/derive_soa.rs) |
| Airlock BFS model check | **0.50 µs** | Built-in `verify.Model` | [airlock.rs](examples/src/airlock.rs) |
| Vault property test + 3-step shrink | **0.35 µs** | Built-in `std.Tape` | [shrinking.rs](examples/src/shrinking.rs) |

---

## Using These Ideas in Your Own Rust

Even without `brs`, four habits from this exploration pay off immediately in any Rust codebase:

- **Keep leaf crates small and private helpers concrete.** Non-generic, non-`#[inline]` private functions in focused crates shrink `expand_crate` and prevent downstream `.rmeta` cascades.
- **Use `#[repr(u8)]` enums with `const` size assertions for refined domains.** You get Blood's 1-byte `Option<Month>` niche layout and exhaustive `match` with zero runtime cost ([refinements.rs](examples/src/refinements.rs)).
- **Model I/O and clocks as zero-cost traits.** Monomorphized capability traits give you fault-injecting `SimFs` and deterministic virtual-time tests with zero dynamic dispatch ([effects_and_simd.rs](examples/src/effects_and_simd.rs), [concurrency.rs](examples/src/concurrency.rs)).
- **Run `brs` in your workspace** for sub-50 ms body-only checks on stable Rust and ~12 ms targeted checks on nightly.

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
python3 scripts/bench_all.py         # end-to-end latency & soundness matrix on fixtures/bench-ws
python3 scripts/bench_3way.py        # 8-example 3-way Rust vs Blood vs bloody-rust benchmark
cargo run --release --bin blood_bench
```

**Further reading:** [Benchmarks & `rustc` Profiles](docs/benchmarks.md) · [Soundness & TCB](docs/soundness.md) · [All 12 Blood-lang Parity Examples](docs/blood-parity.md)
