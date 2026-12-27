<h1 align="center">bloody-rust</h1>

<p align="center">
  Inspired by <a href="https://blood-lang.org/">Blood</a>, I wanted to understand how it was so fast, and what could be brought back to Rust proper without losing what makes Rust good. <strong>This project is that exploration.</strong>
</p>

---

## Why Blood Feels Instant (and Rust Does Not)

On a **warm `check`** where you change one line inside a function body (`fn` body edit), its signature, callers, and downstream crates do not change. Blood's `query-v2` engine checks only that definition (**22.96 ms** private, **30.05 ms** `pub fn`), and its test runner executes only reachable tests (**202–222 ms**, `executed=8 cached=3`).

Spoiler: Rust does none of that.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/blood-vs-rust-dark.svg">
    <source media="(prefers-color-scheme: light)" srcset="docs/blood-vs-rust-light.svg">
    <img alt="1-line body change, from Blood's own examples: bloody-rust takes 15.4 ms, Blood 0.0.24 takes 28.5 ms, and Normal Rust cargo check takes 127.8 ms" src="docs/blood-vs-rust-light.svg" width="1060">
  </picture>
</p>

[Runnable examples](examples/) · [Rust benchmark](examples/src/bin/bench.rs)

*This is only one narrow slice (warm `fn` body edits). We will cover the rest of the build and edit spectrum later. See [Rust vs Blood: full use-case map](docs/rust-vs-blood.md).*

---

## The Waste, and How We Deal With It

When a concrete `fn` body changes without changing its signature (not generic, `#[inline]`, `const`, `async`, or `impl Trait`), downstream crates only ever read its signature from `.rmeta` and never its MIR, so its body cannot affect external types, trait bounds, or coherence.

This looked doable in Rust, so we built **[brs](crates/brs/)**. It did not just work: it beat Blood too.

| Warm 1-line `fn` body edit | Rust 1.101.0 (`cargo`) | Blood 0.0.24 | `brs` | Runnable example |
|---|---:|---:|---:|---|
| **Check** (`incremental`) | 127.82 ms | 28.52 ms | **15.37 ms** | [bench.rs](examples/src/bin/bench.rs) (`cargo run --release --bin bench -- check`) |
| **Test** (6-crate, 11 tests) | 1,321.12 ms | 202.09 ms | **48.02 ms** | [bench.rs](examples/src/bin/bench.rs) (`cargo run --release --bin bench -- test`) |

### Cargo (`~42 ms` + cascades)
**Waste:** Re-reads manifests, checks fingerprints, and cascades `.rmeta` rebuilds across downstream crates.  
**Fix:** Hash the crate interface separately from function bodies ([gate.rs](crates/brs/src/gate.rs)) and replay captured `rustc` flags directly ([check.rs](crates/brs/src/check.rs)).  
**Why it is safe:** Downstream crates never read concrete bodies during `check`, the fast check never touches `target/` (so `cargo build` always sees the edit), and any interface, generic, `#[inline]`, `const`, `async`, or macro edit falls back to full `cargo`.  
**Impact:** Runs in **0.36 ms** instead of **~42 ms** + downstream cascades (**99%** reduction).

*Prior art: [Bazel Turbine](https://github.com/google/turbine) (java-only), [Apple TAPI](https://opensource.apple.com/source/tapi/), and [Buck2](https://buck2.build/) (not drop-in: Cargo hashes full `.rmeta`, not an interface-only ABI).*

### `expand + resolve` (`~34 ms`)
**Waste:** Re-parses, macro-expands, and resolves every file in the crate.  
**Fix:** Cache unchanged sibling files (on disk or in RAM) with concrete bodies stubbed as `{ loop {} }` ([stub.rs](crates/brs-driver/src/stub.rs)).  
**Why it is safe:** `{ loop {} }` has the never type (`!`), which unifies with every return type, so stubbing unchanged concrete sibling bodies preserves every signature visible to the edited function.  
**Impact:** Serves stubbed sibling files from the OS page cache (**~0.5–3 ms**), cutting **~60–80%** of parse and resolve time on multi-file crates (still re-parses signatures).

*Prior art: [rust-analyzer](https://rust-analyzer.github.io/) (Salsa), [Blood](https://blood-lang.org/) (`query-v2`), and [Zig](https://ziglang.org/) (not drop-in: `rustc` parses and macro-expands the whole crate before query caching).*

### `.rmeta` (`~24 ms`)
**Waste:** Re-encodes crate metadata for downstream crates even though no interface changed.  
**Fix:** Stop `rustc_driver` right after checking the edited function ([brs-driver](crates/brs-driver/src/main.rs)).  
**Why it is safe:** Concrete non-inline function bodies are never encoded into `.rmeta`, so the existing `.rmeta` on disk remains valid for every downstream crate.  
**Impact:** Costs **0 ms** instead of **~24 ms** (**100%** reduction).

*Prior art: [rust-analyzer](https://rust-analyzer.github.io/) (not drop-in: `rustc` writes `.rmeta` unconditionally on `cargo check`, with no flag to skip unchanged interfaces).*

### `lints` + coherence (`~14 ms`)
**Waste:** Re-runs privacy checks, lints, and global trait-impl coherence across untouched items.  
**Fix:** Run `tcx.typeck(def_id)` and `tcx.mir_borrowck(def_id)` on only the edited `LocalDefId`.  
**Why it is safe:** A concrete function body cannot add or change trait impls, visibility, or item signatures, so global coherence and untouched items cannot break.  
**Impact:** Checks only the edited body (**0.8–5.3 ms**), cutting **100%** of untouched-item lints and coherence.

*Prior art: [rustc incremental](https://rustc-dev-guide.rust-lang.org/queries/incremental-compilation.html) (drop-in, caches per-`LocalDefId` queries, still runs crate-level lint and coherence passes) and [rust-analyzer](https://rust-analyzer.github.io/) (not drop-in: skips borrowck and full coherence).*

### `incr` disk write (`~12 ms`)
**Waste:** Serializes the incremental dependency graph to disk on every exit.  
**Fix:** Stop `rustc` before persisting the incremental dependency graph back to disk on body-only checks.  
**Why it is safe:** Skipping persistence only omits the on-disk incremental snapshot for this check while still running real `rustc` `typeck` and `mir_borrowck` on the edited body.  
**Impact:** Writes **0 KB/edit** instead of **~12 ms** disk serialization (**100%** reduction, **0 MB** resident RAM).

### Going Further: Resident in RAM
**Waste:** Even with all five slices cut, spawning a fresh `rustc` process and re-reading upstream `.rmeta` from disk still costs **~25–35 ms** per edit.  
**Fix:** Keep `rustc_driver` and stubbed sibling files resident in RAM across edits ([brs-driver](crates/brs-driver/src/main.rs)).  
**Why it is safe:** Each check runs a fresh `rustc` `typeck` and `mir_borrowck` on the edited body and never mutates Cargo's `target/`.  
**Impact:** Drops warm `check` from **~48 ms** down to **12–15 ms** (**~70%** further reduction, at **~15–32 MB** RSS).

*Prior art: [Bazel persistent workers](https://bazel.build/remote/persistent), [tsserver](https://github.com/microsoft/TypeScript/wiki/Standalone-Server-%28tsserver%29), [Bloop](https://scalacenter.github.io/bloop/), and [Gradle Daemon](https://docs.gradle.org/current/userguide/gradle_daemon.html) (not drop-in: `rustc` is a one-shot CLI process with no resident daemon mode).*

### How the Final Binary Still Gets Your Edit
**Build and run:** The fast check writes only to an isolated scratch directory and never touches Cargo's `target/`. Because `target/` still sees the modified `.rs` file as newer than its compiled artifacts, the next `cargo build` or `cargo run` always recompiles and links the new body into the final binary.  
**Tests:** Instead of relinking, the test loop JIT-compiles the edited body with Cranelift (**0.41 ms**), atomically swaps its function-pointer slot in a resident test runner (**1.3 us**), and runs only impacted tests so consumers execute the new body immediately.

---

## Impact on Real Projects

Warm 1-line `fn` body edit (p50, Apple M5 Ultra — [full benchmarks & methodology](docs/benchmarks.md)):

| Project | Baseline (`cargo`) | Blood (`blood 0.0.24`) | `bloody-rust` | Speedup vs Cargo | In-Repo / Source |
|---|---:|---:|---:|---:|---|
| **`incremental`** (`check`) | 127.82 ms | 28.52 ms | **15.37 ms** | **8.3x** *(1.86x vs Blood)* | [examples/src/incremental.rs](examples/src/incremental.rs) · [incremental.blood](examples/blood/incremental.blood) · [bench.rs](examples/src/bin/bench.rs) |
| **6-crate workspace** (`test`, 11 tests) | 1,321.12 ms | 202.09 ms | **48.02 ms** | **27.5x** *(4.21x vs Blood)* | [fixtures/bench-ws/](fixtures/bench-ws/) · [bench.rs](examples/src/bin/bench.rs) |
| **BurntSushi/ripgrep** (`globset`, 10 crates) | 575.94 ms | n/a | **12.27 ms** | **46.9x** | [docs/benchmarks.md](docs/benchmarks.md) |
| **clap-rs/clap** (`clap_lex`, 8 crates) | 420.29 ms | n/a | **44.96 ms** | **9.4x** | [docs/benchmarks.md](docs/benchmarks.md) |
| **ratatui/ratatui** (`ratatui-core`, 45 crates) | 1,195.90 ms | n/a | **177.82 ms** | **6.7x** | [docs/benchmarks.md](docs/benchmarks.md) |
| **tokio-rs/tokio** (`tokio`, 503 files) | 1,022.99 ms | n/a | **188.13 ms** | **5.4x** | [docs/benchmarks.md](docs/benchmarks.md) |

See all 12 official Blood examples in safe Rust in [examples/](examples/) ([3-way results](docs/blood-parity.md)).
