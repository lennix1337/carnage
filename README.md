<h1 align="center">bloody-rust</h1>

<p align="center">
  Inspired by <a href="https://blood-lang.org/">Blood</a>, I wanted to understand how it was so fast, and what could be brought back to Rust proper without losing what makes Rust good. <strong>This project is that exploration.</strong>
</p>

---

- [Why Blood Feels Instant](#why-blood-feels-instant)
- [Why Rust Does Not](#why-rust-does-not)
- [Bringing That to Rust Today](#bringing-that-to-rust-today)
  - [Stopping the Crate Cascade](#stopping-the-crate-cascade)
  - [Skipping the Linker](#skipping-the-linker)
  - [Keeping `rustc` Resident](#keeping-rustc-resident)
  - [Blood's Patterns in Safe Rust](#bloods-patterns-in-safe-rust)
  - [Quick Start](#quick-start)
- [Tomorrow](#tomorrow)

---

## Why Blood Feels Instant

When you change one line inside a private function, its signature, callers, and downstream crates do not change. Blood's `query-v2` engine checks only that definition (**22.96 ms**), and its test runner executes only reachable tests (**202.09 ms**, `executed=8 cached=3`). Even editing a `pub fn` body with an unchanged signature stays fast in Blood (**30.05 ms** check, **221.97 ms** test).

---

## Why Rust Does Not

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/blood-vs-rust-dark.svg">
    <source media="(prefers-color-scheme: light)" srcset="docs/blood-vs-rust-light.svg">
    <img alt="1-line body change, from Blood's own examples: bloody-rust takes 15.4 ms, Blood 0.0.24 takes 28.5 ms, and Normal Rust cargo check takes 127.8 ms" src="docs/blood-vs-rust-light.svg" width="1060">
  </picture>
</p>

*Reproduce this exact comparison on [examples/blood/incremental.blood](examples/blood/incremental.blood) vs [examples/src/incremental.rs](examples/src/incremental.rs) via `python3 scripts/bench_3way.py`.*

Outside that single `rustc` run, Cargo also invalidates `.rmeta` (the crate's compiled type metadata) and cascades rebuilds and relinking across downstream crates (**341 ms** check, **1,321 ms** test, `+3.13 MB/edit`, [full logs](docs/benchmarks.md)).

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

Four steps close the remaining gap to the **5.3 ms** floor on arbitrary Rust:

- **Non-opaque `pub fn` body edits.** Today `brs` conservatively falls back on `pub fn` edits, while Blood checks a `pub fn` body edit in **30.05 ms**. In Rust, a non-generic, non-`#[inline]`, non-`const`, non-`async`, non-RPIT `pub fn` also hides its body from `.rmeta` and can be safely isolated the same way.
- **MIR to `cg_clif` hot-patching.** Cranelift lowering currently handles `(i64, ...) -> i64` bodies and falls back to `cargo test` for richer signatures. Feeding `tcx.optimized_mir(def_id)` straight into `rustc_codegen_cranelift` generalizes atomic hot-patching to any concrete Rust type.
- **`DefId`-exact call graphs.** Replacing AST name edges in [callgraph.rs](crates/brs/src/callgraph.rs) with resolved `tcx` `DefId` edges handles trait objects and function pointers without conservative over-selection.
- **Persistent in-memory HIR in `rustc`.** Even with sibling body stubbing, `brs-driver` still re-parses and re-expands unchanged signatures on 503-file `tokio` (~183 ms). Keeping expanded HIR resident across edits in `rustc` pushes monolithic crates from **188 ms** toward their **5.3 ms** safety floor.

**Further reading:** [Benchmarks & `rustc` Profiles](docs/benchmarks.md), [Soundness & TCB](docs/soundness.md), [All 12 Blood-lang Parity Examples](docs/blood-parity.md)
