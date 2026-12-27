<h1 align="center">bloody-rust</h1>

<p align="center">
  Inspired by <a href="https://blood-lang.org/">Blood</a>, I wanted to understand how it was so fast — and what could be brought back to Rust proper without losing what makes Rust good. <strong>This project is that exploration.</strong>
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

Change one line inside a private function, and its signature, callers, and downstream crates do not change.

Blood builds its compiler around that fact. Its `query-v2` engine checks and caches individual definitions (**22.96 ms**), and its test runner executes only the tests reachable from what changed (**202.09 ms**, `executed=8 cached=3`).

---

## Why Rust Does Not

### Cargo vs `rustc`

Rust splits compilation across two tools: **Cargo** orchestrates the workspace dependency graph and invokes **`rustc`** once per crate.

- **Cargo** invalidates a crate's `.rmeta` *(compiled crate metadata—types, signatures, and trait impls—read by downstream crates)* on any edit, cascading rebuilds and relinking across downstream crates.
- **`rustc`** caches `typeck` and `mir_borrowck`, but still re-parses every file in the crate, re-encodes `.rmeta`, and writes its dependency graph on every run.

On an Apple M5 Ultra (6-crate workspace, 11 tests — [full logs](docs/benchmarks.md)):

| 1-line edit inside a private function | Normal Rust (`cargo`) | Blood (`blood 0.0.24`) | Hardware Floor |
|---|---:|---:|---:|
| Edit → `check` (p50) | 341.32 ms | 22.96 ms | 0.09 ms file read · 5.3 ms spawn |
| Edit → `test` (p50) | 1,321.12 ms | 202.09 ms | +3.13 MB/edit disk churn in Cargo |

### Where the 401 ms Actually Goes

Profiling a 1-line edit with `rustc -Z time-passes` separates the irreducible safety floor from repeated work:

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/time-breakdown-dark.svg">
    <source media="(prefers-color-scheme: light)" srcset="docs/time-breakdown-light.svg">
    <img alt="Donut chart of rustc -Z time-passes on a 1-line edit in 503-file tokio: 5.3 ms (1.3%) is irreducible typeck and borrowck of the edited function, while 98.7% (396 ms) is eliminable repeated work" src="docs/time-breakdown-light.svg" width="1060">
  </picture>
</p>

---

## Bringing That to Rust Today

### Stopping the Crate Cascade

`brs` parses only modified files with `syn`, splits a BLAKE3 `interface_hash` from private body hashes ([gate.rs](crates/brs/src/gate.rs)), and replays captured `rustc` flags ([check.rs](crates/brs/src/check.rs)) into a scratch `.rmeta` with an isolated `-C incremental` cache. Downstream crates never see a change.

Any edit to signatures, `pub` items, `impl Trait` / RPIT, `const fn`, `async fn`, `unsafe fn`, generics, `#[inline]`, macros, nested `impl` blocks, or syntax fails closed to full `cargo` ([docs/soundness.md](docs/soundness.md)).

Works on **stable Rust** across real OSS workspaces:

| Workspace (1-line private body edit → `check` p50) | Normal Rust (`cargo`) | Blood (`blood 0.0.24`) | `bloody-rust` (stable) | Speedup |
|---|---:|---:|---:|---:|
| `fixtures/bench-ws` (6 crates, 5 skipped) | 341.32 ms | 22.96 ms *(1 file)* | **48.37 ms** | **7.1×** |
| `BurntSushi/ripgrep` (`globset`, 4 skipped) | 305.88 ms | — | **51.96 ms** | **5.9×** |
| `clap-rs/clap` (`clap_lex`, 6 skipped) | 420.29 ms | — | **44.96 ms** | **9.4×** |
| `ratatui/ratatui` (`ratatui-core`, 44 skipped) | 1,195.90 ms | — | **177.82 ms** | **6.7×** |

### Skipping the Linker

`cargo test` takes over a second because every edit re-runs LLVM, `ld_prime`, and macOS codesigning.

`brs daemon` keeps workspace metadata, the call graph, a `cranelift-jit` AArch64 cache (~8 MB RSS), and a shadow test-runner dylib with atomic dispatch slots in RAM ([daemon.rs](crates/brs/src/daemon.rs), [hot_runner.rs](crates/brs/src/hot_runner.rs)). On a body edit, `brs test` runs real `rustc`, JIT-compiles the changed body (**0.41 ms**), patches the slot (**1.3 µs**), and runs only impacted tests (**33 µs**):

| 11-Test Suite (8 impacted, 3 unrelated skipped/cached) | Normal Rust (`cargo`) | Blood (`blood 0.0.24`) | `bloody-rust` (`brs test`) |
|---|---:|---:|---:|
| Edit → `test` p50 | 1,321.12 ms | 202.09 ms | **48.02 ms** *(4.21× vs Blood · 27.5× vs Cargo)* |
| Edit → `test` p95 | 1,338.48 ms | 1,824.52 ms | **50.40 ms** *(36× vs Blood)* |
| Disk growth per edit | +3,130 KB | — | **0.00 KB** |

### Keeping `rustc` Resident

On 503-file `tokio`, subprocess `rustc` still spends ~400 ms re-expanding unchanged files and writing unused `.rmeta`.

`brs-driver` ([crates/brs-driver/](crates/brs-driver/)) keeps nightly `librustc_driver` resident in RAM, stubs unchanged concrete sibling bodies with `{ loop {} }` ([stub.rs](crates/brs-driver/src/stub.rs)), runs `tcx.typeck(def_id)` and `tcx.mir_borrowck(def_id)` on only the edited `LocalDefId`, and stops before metadata encoding:

| Nightly Check (1-line private body edit) | Normal Rust (`cargo +nightly`) | Blood (`blood 0.0.24`) | `bloody-rust` (`brs-driver`) |
|---|---:|---:|---:|
| `BurntSushi/ripgrep` (`globset`, 10 crates) | 575.94 ms | 22.96 ms *(1 file)* | **12.27 ms** *(0.77 ms typeck+borrowck)* |
| `tokio-rs/tokio` (`tokio`, 503 files, all features) | 1,022.99 ms | — | **188.13 ms** *(5.30 ms typeck+borrowck)* |

### Blood's Patterns in Safe Rust

All 11 official `.blood` examples from [blood-lang.org](https://blood-lang.org/) live in [examples/blood/](examples/blood/) beside safe Rust equivalents in [examples/src/](examples/src/), benchmarked 3-way with [scripts/bench_3way.py](scripts/bench_3way.py) ([catalog](docs/blood-parity.md)):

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

Runtime compute (`--release`, Apple M5 Ultra):

| Workload | Normal Rust / `bloody-rust` | Blood (`blood 0.0.24`) | Source |
|---|---:|---:|---|
| 50 MB SIMD byte scan | **0.534 ms** (**91.4 GB/s**) | 0.592 ms *(82.5 GB/s)* | [effects_and_simd.rs](examples/src/effects_and_simd.rs) |
| 1M-row `Star` → `SoA` pack | 0.934 ms | **0.701 ms** | [derive_soa.rs](examples/src/derive_soa.rs) |
| Airlock BFS model check | **0.50 µs** | Built-in `verify.Model` | [airlock.rs](examples/src/airlock.rs) |
| Vault property test + 3-step shrink | **0.35 µs** | Built-in `std.Tape` | [shrinking.rs](examples/src/shrinking.rs) |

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

Three engineering steps close the remaining gap to the **5.3 ms** irreducible floor on arbitrary Rust:

- **MIR → `cg_clif` hot-patching.** Cranelift lowering currently handles `(i64, ...) → i64` bodies and falls back to `cargo test` for richer signatures. Feeding `tcx.optimized_mir(def_id)` straight into `rustc_codegen_cranelift` generalizes atomic hot-patching to any concrete Rust type.
- **`DefId`-exact call graphs.** Replacing AST name edges in [callgraph.rs](crates/brs/src/callgraph.rs) with resolved `tcx` `DefId` edges handles trait objects and function pointers without conservative over-selection.
- **Persistent in-memory HIR in `rustc`.** Even with sibling body stubbing, `brs-driver` still re-parses and re-expands unchanged signatures on 503-file `tokio` (~183 ms). Keeping expanded HIR resident across edits in `rustc` pushes monolithic crates from **188 ms** toward their **5.3 ms** safety floor.

**Further reading:** [Benchmarks & `rustc` Profiles](docs/benchmarks.md) · [Soundness & TCB](docs/soundness.md) · [All 12 Blood-lang Parity Examples](docs/blood-parity.md)
