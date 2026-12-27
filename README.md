<h1 align="center">bloody-rust</h1>

<p align="center">
  Sub-second edit-check-test loops for real Rust workspaces (CLI: <code>brs</code>) — <strong>12.3 ms</strong> checks on <code>ripgrep</code> (<strong>46.9× faster</strong> than Cargo) and <strong>48.0 ms</strong> edit-to-test runs (<strong>27.5× faster</strong> than <code>cargo test --workspace</code>) with zero false-green passes.
</p>

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/pipeline-dark.svg">
    <source media="(prefers-color-scheme: light)" srcset="docs/pipeline-light.svg">
    <img alt="bloody-rust 4-stage pipeline: T1 AST/BLAKE3 interface gate, T4 resident rustc_driver typeck and borrowck, T2 Cranelift AArch64 memoized cache, and T3 atomic slot patch with call-graph-scoped tests" src="docs/pipeline-light.svg" width="1060">
  </picture>
</p>

---

## Why bloody-rust

Rust already gives you memory safety without a garbage collector, native SIMD, zero-cost abstractions, and a production ecosystem. Its one glaring pain point is inner-loop latency: change one line inside a private function, and Cargo invalidates `.rmeta`, cascades across downstream crates, re-runs LLVM, and re-links every test binary.

**bloody-rust (`brs`)** eliminates that cascade without leaving Rust or relaxing soundness:

- **12–48 ms inner loop** — **12.27 ms** checks on `BurntSushi/ripgrep` (**46.9×** faster than Cargo), **44.96 ms** on `clap`, **177.82 ms** on 45-crate `ratatui`, and **48.02 ms** end-to-end edit-to-test with **0 KB/edit** disk growth.
- **Real `rustc` soundness, fail-closed** — every fast-path edit still runs real `rustc` type checking and borrow checking. Any edit to signatures, `pub` items, `impl Trait`/RPIT, `const fn`, `async fn`, generics, `#[inline]`, macros, or syntax falls back to full `cargo`.
- **Zero-linker hot testing** — a resident daemon compiles only the edited body with Cranelift (`0.41 ms`), patches its function slot atomically (`1.3 µs`), and runs only call-graph-impacted tests (`33 µs`).
- **Exceeds [blood-lang.org](https://blood-lang.org/) while staying Rust** — ships tested, zero-warning Rust counterparts for all 12 `blood-lang.org` examples alongside Cargo, crates.io, and audited production tooling.

## Benchmarks

Measured on Apple M5 Ultra for a 1-line private function body edit. Full methodology, `rustc -Z time-passes` profiles, and stage breakdowns are in **[docs/benchmarks.md](docs/benchmarks.md)**.

| Workload | Baseline (`cargo`) | `bloody-rust` | Speedup |
|---|---:|---:|---:|
| **`BurntSushi/ripgrep`** check (`globset`, 10 crates) | 575.94 ms | **12.27 ms** | **46.9×** |
| **`clap-rs/clap`** check (`clap_lex`, 8 crates) | 420.29 ms | **44.96 ms** | **9.35×** |
| **`ratatui/ratatui`** check (`ratatui-core`, 45 crates) | 1,195.90 ms | **177.82 ms** | **6.73×** |
| **`tokio-rs/tokio`** check (`tokio`, 503 files) | 1,022.99 ms | **188.13 ms** | **5.44×** |
| **`fixtures/bench-ws`** edit-to-test (6 crates, 11 tests) | 1,321.12 ms | **48.02 ms** | **27.5×** |

## How It Works

```text
CARGO (slow: ~1,321 ms · +3.13 MB/edit)
─────────────────────────────────────────────────────────────────────────────
Edit private fn ─▶ rustc + LLVM + rmeta ─▶ cascade 5 rdeps ─▶ ld + codesign ─▶ run all tests

BLOODY-RUST (fast: 12.3 ms check · 48.0 ms test · 0 KB/edit)
─────────────────────────────────────────────────────────────────────────────
Edit private fn
 ├─ T1 Gate (0.36 ms)        AST + BLAKE3 proves interface_hash unchanged ─▶ skip all rdeps
 ├─ T4 Driver (12–43 ms)     real rustc typeck + mir_borrowck on edited DefId only
 ├─ T2 Cranelift (0.41 ms)   JIT-compile changed body ─▶ cache[(fn, body_hash)]
 └─ T3 Hot Runner (34 us)    atomic slot patch ─▶ run only call-graph-impacted tests
```

See **[docs/soundness.md](docs/soundness.md)** for the full fail-closed decision tree, `StubbingFileLoader` invariants, fault-injection verification matrix, and current PoC limits.

## Normal Rust vs Blood-lang vs `bloody-rust`

`bloody-rust`'s goal is to match or beat [blood-lang.org](https://blood-lang.org/) on every dimension without abandoning Rust's compiler, borrow checker, or ecosystem. All three toolchains (`rustc 1.101.0` / `1.103.0-nightly`, `blood 0.0.24`, and `brs`) were benchmarked head-to-head on the same Apple M5 Ultra. See **[docs/benchmarks.md](docs/benchmarks.md)** and **[docs/blood-parity.md](docs/blood-parity.md)** for full details and all 12 parity examples.

| Dimension | Normal Rust (`cargo`) | Blood (`blood 0.0.24`) | `bloody-rust` (`brs`) |
|---|---|---|---|
| **1-line check (p50)** | 341–576 ms *(ws)* | 22.96 ms *(p95 107.1 ms)* | **12.27 ms** *(`ripgrep`, 1.87× faster than Blood)* |
| **1-line test, 11 tests (p50)** | 1,321.12 ms | 202.09 ms *(p95 1,824.5 ms)* | **48.02 ms** *(p95 50.4 ms, **4.21× faster than Blood**)* |
| **Scoped test execution** | Runs all 11 + doctests | `executed=8, cached=3` | `executed=8, skipped=3` (**33 µs**, 0 KB/edit disk) |
| **50 MB SIMD scan (`--release`)** | **0.534 ms** (**91.4 GB/s**) | 0.592 ms (82.5 GB/s) | **0.534 ms** (**91.4 GB/s**, 1.11× faster than Blood) |
| **1M-row `Star` -> `SoA` pack** | 0.934 ms | **0.701 ms** | 0.934 ms *(identical release codegen)* |
| **Refinement layout (`Option<Month>`)** | 1 byte (`#[repr(u8)]`) | 1 byte (`where 1..=12`) | 1 byte *(compile-time `const` asserted)* |
| **Model check + shrinking** | **0.50 µs** / **0.35 µs** | Built-in `verify.Model` / `Tape` | **0.50 µs** / **0.35 µs** ([airlock.rs](examples/src/airlock.rs), [shrinking.rs](examples/src/shrinking.rs)) |
| **Deterministic concurrency** | **2.5 ns** (4 scenarios) | Built-in `all`/`race`/`scope` | **2.5 ns**, exact virtual-ms logs (`26, 20, 34, 56 ms`) |
| **Memory safety & ecosystem** | Production-proven, no GC | Pre-alpha, unaudited TLS | **100% Rust**, Cargo, crates.io, audited crypto |

## Quick Start

```bash
git clone git@github.com:stefanpenner/bloody-rust.git
cd bloody-rust

# Optional: enable the 12 ms nightly brs-driver fast path
rustup toolchain install nightly --profile minimal --component rustc-dev

# Build and install `brs` (+ `brs-driver` if nightly is installed) to ~/.local/bin
./scripts/install.sh
brs doctor
```

Run `brs` against any Cargo workspace:

```bash
brs daemon -w /path/to/workspace &   # start resident worker
brs check  -w /path/to/workspace     # sub-second body-only check
brs test   -w /path/to/workspace     # Cranelift hot-patched, scoped tests
brs status -w /path/to/workspace     # inspect RSS, cache hits, driver status
brs stop   -w /path/to/workspace     # stop resident worker
```

Reproduce all tests and benchmarks:

```bash
cargo test --workspace
python3 scripts/bench_all.py
cargo run --release --bin blood_bench
```
