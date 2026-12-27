<h1 align="center">bloody-rust</h1>

<p align="center">
  Inspired by <a href="https://blood-lang.org/">Blood</a>, I wanted to understand how it was so fast, and what could be brought back to Rust proper without losing what makes Rust good. <strong>This project is that exploration.</strong>
</p>

---

- [Why Blood Feels Instant](#why-blood-feels-instant)
- [Why Rust Does Not](#why-rust-does-not)
  - [Cargo vs `rustc`](#cargo-vs-rustc)
  - [Where the 401 ms Actually Goes](#where-the-401-ms-actually-goes)
- [Bringing That to Rust Today](#bringing-that-to-rust-today)
  - [Stopping the Crate Cascade](#stopping-the-crate-cascade)
  - [Skipping the Linker](#skipping-the-linker)
  - [Keeping `rustc` Resident](#keeping-rustc-resident)
  - [Blood's Patterns in Safe Rust](#bloods-patterns-in-safe-rust)
  - [Quick Start](#quick-start)
- [Tomorrow](#tomorrow)

---

## Why Blood Feels Instant

When you change one line inside a private function, its signature, callers, and downstream crates do not change.

Blood's `query-v2` engine checks and caches individual definitions (**22.96 ms**), and its test runner runs only the tests reachable from what changed (**202.09 ms**, `executed=8 cached=3`).

---

## Why Rust Does Not

### Cargo vs `rustc`

**Cargo** manages the workspace graph and runs **`rustc`** once per crate.

- **Cargo** invalidates `.rmeta` (the crate's compiled type metadata) on any edit and rebuilds downstream crates.
- **`rustc`** caches `typeck` and `mir_borrowck`, but still re-parses every file, re-encodes `.rmeta`, and writes its dep-graph.

On an Apple M5 Ultra (6-crate workspace, 11 tests, [full logs](docs/benchmarks.md)):

| 1-line edit inside a private function | Normal Rust (`cargo`) | Blood (`blood 0.0.24`) | Hardware Floor |
|---|---:|---:|---:|
| Edit to `check` (p50) | 341.32 ms | 22.96 ms | 0.09 ms file read, 5.3 ms spawn |
| Edit to `test` (p50) | 1,321.12 ms | 202.09 ms | +3.13 MB/edit disk churn in Cargo |

### Where the 401 ms Actually Goes

Profiling a 1-line edit with `rustc -Z time-passes` separates the irreducible safety floor from repeated work:

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/time-breakdown-dark.svg">
    <source media="(prefers-color-scheme: light)" srcset="docs/time-breakdown-light.svg">
    <img alt="Profiler flame-chart and donut chart of rustc -Z time-passes on a 1-line edit in 503-file tokio: 5.3 ms (1.3%) is irreducible typeck and borrowck of the edited function, while 396 ms (98.7%) is eliminable repeated work" src="docs/time-breakdown-light.svg" width="1060">
  </picture>
</p>

#### `expand_crate` and `resolve_crate` (119 ms + 45 ms)
`rustc` re-parses, macro-expands, and resolves every `.rs` file in the crate on every invocation. **Safe to cut** for unchanged sibling files whenever `const`, `async`, RPIT, and macro definitions stay intact (stubbing concrete sibling bodies with `{ loop {} }` in RAM).

#### `generate_crate_metadata` (82 ms)
`rustc` re-encodes `.rmeta` for downstream crates on every run. **Safe to cut** whenever the crate's public interface hash is unchanged (all private, non-opaque body edits).

#### `misc checks, lints` and `coherence_checking` (74 ms + 38 ms)
`rustc` re-checks privacy, lints, and global trait-impl overlap across untouched items. **Safe to cut** whenever the edit touches only a private body with no nested `impl` or `pub` items.

#### `serialize incr cache` (38 ms)
`rustc` writes its incremental dependency graph back to disk before exiting. **Safe to cut** in all cases where the compiler stays resident in RAM (`brs-driver` stopping before persistence).

#### Cross-crate cascades and relinking (Cargo + LLVM + `ld_prime`, ~250 to 1,000+ ms)
Outside that single `rustc` run, Cargo invalidates downstream crates and relinks every test binary. **Safe to cut** whenever `interface_hash` is unchanged (skip downstream crates) and the edited body can be JIT-compiled and patched into a warm test runner.

---

## Bringing That to Rust Today

### Stopping the Crate Cascade

`brs` parses only modified files with `syn`, splits a BLAKE3 `interface_hash` from private body hashes ([gate.rs](crates/brs/src/gate.rs)), and replays captured `rustc` flags ([check.rs](crates/brs/src/check.rs)) into a scratch `.rmeta` with an isolated `-C incremental` cache. Downstream crates never see a change.

Any edit to signatures, `pub` items, `impl Trait` / RPIT, `const fn`, `async fn`, `unsafe fn`, generics, `#[inline]`, macros, nested `impl` blocks, or syntax falls back to full `cargo` ([docs/soundness.md](docs/soundness.md)).

This works on **stable Rust** across real OSS workspaces:

| Workspace (1-line private body edit to `check`, p50) | Normal Rust (`cargo`) | Blood (`blood 0.0.24`) | `bloody-rust` (stable) | Speedup |
|---|---:|---:|---:|---:|
| `fixtures/bench-ws` (6 crates, 5 skipped) | 341.32 ms | 22.96 ms *(1 file)* | **48.37 ms** | **7.1x** |
| `BurntSushi/ripgrep` (`globset`, 4 skipped) | 305.88 ms | n/a | **51.96 ms** | **5.9x** |
| `clap-rs/clap` (`clap_lex`, 6 skipped) | 420.29 ms | n/a | **44.96 ms** | **9.4x** |
| `ratatui/ratatui` (`ratatui-core`, 44 skipped) | 1,195.90 ms | n/a | **177.82 ms** | **6.7x** |

### Skipping the Linker

`cargo test` takes over a second because every edit re-runs LLVM, `ld_prime`, and macOS codesigning.

`brs daemon` keeps workspace metadata, the call graph, a `cranelift-jit` AArch64 cache (~8 MB RSS), and a shadow test-runner dylib with atomic dispatch slots in RAM ([daemon.rs](crates/brs/src/daemon.rs), [hot_runner.rs](crates/brs/src/hot_runner.rs)). On a body edit, `brs test` runs real `rustc`, JIT-compiles the changed body (**0.41 ms**), patches the slot (**1.3 us**), and runs only impacted tests (**33 us**):

| 11-Test Suite (8 impacted, 3 unrelated skipped/cached) | Normal Rust (`cargo`) | Blood (`blood 0.0.24`) | `bloody-rust` (`brs test`) |
|---|---:|---:|---:|
| Edit to `test` p50 | 1,321.12 ms | 202.09 ms | **48.02 ms** *(4.21x vs Blood, 27.5x vs Cargo)* |
| Edit to `test` p95 | 1,338.48 ms | 1,824.52 ms | **50.40 ms** *(36x vs Blood)* |
| Disk growth per edit | +3,130 KB | n/a | **0.00 KB** |

### Keeping `rustc` Resident

On 503-file `tokio`, subprocess `rustc` still spends ~400 ms re-expanding unchanged files and writing unused `.rmeta`.

`brs-driver` ([crates/brs-driver/](crates/brs-driver/)) keeps nightly `librustc_driver` resident in RAM, stubs unchanged concrete sibling bodies with `{ loop {} }` ([stub.rs](crates/brs-driver/src/stub.rs)), runs `tcx.typeck(def_id)` and `tcx.mir_borrowck(def_id)` on only the edited `LocalDefId`, and stops before metadata encoding:

| Nightly Check (1-line private body edit) | Normal Rust (`cargo +nightly`) | Blood (`blood 0.0.24`) | `bloody-rust` (`brs-driver`) |
|---|---:|---:|---:|
| `BurntSushi/ripgrep` (`globset`, 10 crates) | 575.94 ms | 22.96 ms *(1 file)* | **12.27 ms** *(0.77 ms typeck+borrowck)* |
| `tokio-rs/tokio` (`tokio`, 503 files, all features) | 1,022.99 ms | n/a | **188.13 ms** *(5.30 ms typeck+borrowck)* |

### Blood's Patterns in Safe Rust

All 11 official `.blood` examples from [blood-lang.org](https://blood-lang.org/) live in [examples/blood/](examples/blood/) beside safe Rust equivalents in [examples/src/](examples/src/), benchmarked 3-way with [scripts/bench_3way.py](scripts/bench_3way.py) ([catalog](docs/blood-parity.md)):

| Official `blood-lang.org` Example (1-line edit to `check`) | Normal Rust (`cargo`) | Blood (`blood 0.0.24`) | `bloody-rust` (`brs-driver`) | vs Blood |
|---|---:|---:|---:|---:|
| `orbit` (CLI + `Stdio`/`Env` effects) | 122.13 ms | 36.20 ms | **11.57 ms** | **3.13x** |
| `derive-soa` (`Star` to `StarSoA` columns) | 123.87 ms | 24.44 ms | **11.03 ms** | **2.22x** |
| `derive-json` (`rename` + `omit_empty`) | 121.73 ms | 24.47 ms | **12.57 ms** | **1.95x** |
| `derive-cli` (short, long, default flags) | 126.94 ms | 42.14 ms | **12.79 ms** | **3.29x** |
| `examples` (`SimFs` EIO + NEON SIMD) | 127.09 ms | 29.39 ms | **12.53 ms** | **2.35x** |
| `concurrency` (`all` / `race` / `race_ok` / `scope`) | 168.66 ms | 30.23 ms | **15.64 ms** | **1.93x** |
| `incremental` (call-graph pricing tests) | 127.82 ms | 28.52 ms | **15.37 ms** | **1.86x** |
| `refinements` (1-byte `Option<Month>` niche) | 157.54 ms | 23.63 ms | **13.09 ms** | **1.81x** |

Runtime compute (`--release`, Apple M5 Ultra):

| Workload | Normal Rust / `bloody-rust` | Blood (`blood 0.0.24`) | Source |
|---|---:|---:|---|
| 50 MB SIMD byte scan | **0.534 ms** (**91.4 GB/s**) | 0.592 ms *(82.5 GB/s)* | [effects_and_simd.rs](examples/src/effects_and_simd.rs) |
| 1M-row `Star` to `SoA` pack | 0.934 ms | **0.701 ms** | [derive_soa.rs](examples/src/derive_soa.rs) |
| Airlock BFS model check | **0.50 us** | Built-in `verify.Model` | [airlock.rs](examples/src/airlock.rs) |
| Vault property test + 3-step shrink | **0.35 us** | Built-in `std.Tape` | [shrinking.rs](examples/src/shrinking.rs) |

### Quick Start

```bash
git clone git@github.com:stefanpenner/bloody-rust.git
cd bloody-rust

# Optional: enable the 12 ms nightly brs-driver fast path
rustup toolchain install nightly --profile minimal --component rustc-dev

./scripts/install.sh
brs doctor
```

```bash
brs daemon -w /path/to/workspace &   # start resident worker
brs check  -w /path/to/workspace     # sub-second body-only check
brs test   -w /path/to/workspace     # Cranelift hot-patched, scoped tests
brs status -w /path/to/workspace     # inspect RSS, cache hits, driver status
brs stop   -w /path/to/workspace     # stop resident worker
```

```bash
cargo test --workspace               # 38 unit tests (brs + all 12 Blood parity examples)
python3 scripts/bench_all.py         # end-to-end latency & soundness matrix
python3 scripts/bench_3way.py        # 8-example 3-way Rust vs Blood vs bloody-rust benchmark
cargo run --release --bin blood_bench
```

---

## Tomorrow

Three steps close the remaining gap to the **5.3 ms** floor on arbitrary Rust:

- **MIR to `cg_clif` hot-patching.** Cranelift lowering currently handles `(i64, ...) -> i64` bodies and falls back to `cargo test` for richer signatures. Feeding `tcx.optimized_mir(def_id)` straight into `rustc_codegen_cranelift` generalizes atomic hot-patching to any concrete Rust type.
- **`DefId`-exact call graphs.** Replacing AST name edges in [callgraph.rs](crates/brs/src/callgraph.rs) with resolved `tcx` `DefId` edges handles trait objects and function pointers without conservative over-selection.
- **Persistent in-memory HIR in `rustc`.** Even with sibling body stubbing, `brs-driver` still re-parses and re-expands unchanged signatures on 503-file `tokio` (~183 ms). Keeping expanded HIR resident across edits in `rustc` pushes monolithic crates from **188 ms** toward their **5.3 ms** safety floor.

**Further reading:** [Benchmarks & `rustc` Profiles](docs/benchmarks.md), [Soundness & TCB](docs/soundness.md), [All 12 Blood-lang Parity Examples](docs/blood-parity.md)
