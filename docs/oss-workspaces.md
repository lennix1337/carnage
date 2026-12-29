# Real OSS Workspaces: Bottleneck Analysis and Prior Art

`carnage` accelerates warm concrete function body checks by 3.2× to 24.9× over stable `cargo check` across four unmodified OSS workspaces.

This document explains what drove each result in the [README](../README.md#real-oss-workspaces), what capped each speedup, and how each bottleneck relates to upstream `rust-lang` work.
All numbers report p50 wall-clock times for a warm 1-line concrete function body `check` on Apple M5 Ultra with zero project changes.

| Project | Edited crate | Rust (`cargo check`) | `carnage` (Rust) | Speedup | Mode |
|---|---|---:|---:|---:|---|
| **[ripgrep](../benchmarks/ripgrep/)** | `globset` (10 crates) | 305.88 ms *(575.94 ms nightly)* | **12.27 ms** | **24.9x** *(46.9x)* | resident nightly `carnage-driver` |
| **[clap](../benchmarks/clap/)** | `clap_lex` (8 crates) | 420.29 ms | **44.96 ms** | **9.4x** | stable daemon |
| **[ratatui](../benchmarks/ratatui/)** | `ratatui-core` (45 crates) | 1,195.90 ms | **177.82 ms** | **6.7x** | stable daemon |
| **[tokio](../benchmarks/tokio/)** | `tokio` (503 files) | 605.73 ms *(1,022.99 ms nightly)* | **188.13 ms** | **3.2x** *(5.4x)* | resident nightly `carnage-driver` |

### Full Matrix (`oss_bench all 3`, Apple M5 Ultra)

| Project | Cold `cargo check` | Warm Body (`cargo` vs `carnage`) | Warm Sig (`cargo` vs `carnage`) | Warm `cargo test --lib` | Type-Error Caught |
|---|---:|---:|---:|---:|:---:|
| **ripgrep** | 2,347.55 ms | 305.88 ms vs **12.27 ms** *(24.9x)* | 362.85 ms vs 517.61 ms *(fallback)* | 1,787.24 ms | Yes |
| **clap** | 1,277.35 ms | 420.29 ms vs **44.96 ms** *(9.4x)* | 511.57 ms vs 596.08 ms *(fallback)* | 3,245.81 ms | Yes |
| **ratatui** | 27,154.92 ms | 1,195.90 ms vs **177.82 ms** *(6.7x)* | 1,261.70 ms vs 1,371.66 ms *(fallback)* | 5,077.82 ms | Yes |
| **tokio** | 3,919.83 ms | 605.73 ms vs **188.13 ms** *(3.2x)* | 2,495.33 ms vs **1,106.46 ms** *(2.26x)* | 3,380.26 ms | Yes |

*Note: Warm concrete function body `carnage` numbers use the warm daemon or resident `carnage-driver`. Warm signature edits fail closed to `cargo` in one-shot `oss_bench` and use `SymbolIndex` early cutoff in daemon mode.*

---

## 1. `ripgrep` (`globset`): 305.88 ms -> 12.27 ms (24.9x)

Resident `carnage-driver` checks the edited `globset` function in 0.77 ms while skipping Cargo fingerprinting and 4 downstream crates.

- **Drivers of the speedup:**
  - `carnage` bypassed Cargo workspace fingerprinting and skipped 4 downstream crates.
  - Resident nightly `carnage-driver` stayed in RAM and skipped `.rmeta` emission and incremental disk writes.
  - It ran `tcx.typeck` and `tcx.mir_borrowck` on the edited `LocalDefId` in **0.77 ms**.
  - `globset` contains few files, so parsing, macro expansion, and name resolution finished in ~11 ms.
- **Active bottleneck:**
  - Even with `typeck + borrowck` at `0.77 ms`, `rustc_driver` re-parses crate signatures and reads upstream `.rmeta` (~11.5 ms) on every check.
  - `rustc` does not retain an in-memory crate graph across invocations.
- **Next step:** Add persistent in-memory `Session` and AST caching, or adopt an upstream `rustc` daemon mode.

## 2. `clap` (`clap_lex`): 420.29 ms -> 44.96 ms (9.4x)

Skipping Cargo and 6 downstream crates reduces `clap_lex` check latency to 44.96 ms on the stable daemon.

- **Drivers of the speedup:**
  - `carnage` bypassed Cargo and skipped 6 downstream crates (`clap_builder`, `clap`, and others), checking only `clap_lex`.
- **Active bottleneck:**
  - This benchmark used the **stable daemon**, which spawns a fresh `rustc` process on every edit.
  - Process startup, `.rmeta` serialization, crate-level lints, and incremental graph persistence cost ~30–40 ms per run.
- **Next step:** Run `clap` with resident nightly `carnage-driver` (the same path as `ripgrep`) to reduce `clap_lex` latency to **12–15 ms**.

## 3. `ratatui` (`ratatui-core`): 1,195.90 ms -> 177.82 ms (6.7x)

Skipping 44 downstream crates and Cargo workspace fingerprinting accelerates `ratatui-core` checks by 6.7x on the stable daemon.

- **Drivers of the speedup:**
  - `carnage` skipped **44 downstream crates** and all Cargo workspace fingerprinting.
- **Active bottleneck:**
  - This benchmark used the **stable daemon**, which pays for a fresh `rustc` spawn, a full `.rmeta` write, and full-crate lints and coherence checks.
  - `ratatui-core` is a large multi-file crate.
  - Without sibling-body stubbing (`{ loop {} }`) in `carnage-driver`, stable `rustc` typechecks and lints the entire `ratatui-core` crate.
- **Next step:** Run `ratatui` with resident nightly `carnage-driver` and sibling-body stubbing to remove `ratatui-core` body work and `.rmeta` writes, targeting **~30–50 ms**.

## 4. `tokio` (`tokio`, 503 files): 605.73 ms -> 188.13 ms (3.2x / 5.4x vs nightly)

`carnage-driver` checks `tokio/src/util/rand.rs` in 5.30 ms, but serial parsing, macro expansion, and resolution across 503 files still cost ~183 ms.

- **Drivers of the speedup:**
  - `carnage` skipped Cargo and 6 downstream crates.
  - `carnage-driver` ran `typeck + borrowck` on `tokio/src/util/rand.rs` in **5.30 ms**.
- **Active bottleneck:**
  - `tokio` is a **503-file monolithic crate** with heavy `#[cfg(...)]` and macro expansion.
  - Sibling bodies use `{ loop {} }` stubs and `typeck + borrowck` takes **5.30 ms**.
  - Even then, `rustc_driver` pays **~183 ms** per edit to lex, parse, macro-expand, and resolve all 503 files.
- **Next steps:**
  - **User code:** Split monolithic crates into smaller crates to reduce check latency linearly with file count (from ~188 ms toward ~15 ms).
  - **`rustc` nightly (available today):** The parallel frontend (`-Z threads=8`, default on `nightly-2026-11-14+`) parallelizes `typeck` and `mir_borrowck`. It yields up to ~40% faster `cargo check` on large leaf crates.
  - **`carnage` / `rustc`:** Cache macro-expanded ASTs per file or parallelize parse, expansion, and resolution.

---

## Upstream `rust-lang` Prior Art

Each bottleneck in these four workspaces maps to a documented `rustc` architectural constraint or active upstream effort.

`carnage` does not replace `rustc`. Instead, it addresses four specific gaps in the upstream pipeline:

1. **Parallel frontend (`-Z threads=N` / `--jobs-frontend=N`):**
   - Nightly (`nightly-2026-11-14`) enables this frontend by default for `typeck`, `mir_borrowck`, and MIR passes. This yields up to ~40% faster `cargo check` on large leaf crates.
   - **Serial remainder:** Lexing, parsing, macro expansion, and name resolution (`resolve`) remain sequential. That sequential phase creates the ~183 ms floor measured on `tokio`.
2. **Macro-first pipeline (`MacroExpander::fully_expand_fragment`):**
   - `rustc` lexes, parses, and expands macros across the entire crate before incremental query tracking begins.
   - Editing one file inside a 503-file crate therefore forces `rustc` to re-parse and re-expand all 503 files.
3. **`.rmeta` early cutoff and pipelined compilation:**
   - Cargo and `rustc` pipelining emit `.rmeta` early so downstream crates can start before codegen finishes.
   - However, `rustc` still writes `.rmeta` unconditionally on `cargo check` and mixes spans and metadata hashes that trigger downstream crate checks on concrete function body edits.
   - `carnage` gates this externally with an interface hash, similar to Bazel Turbine and Apple TAPI.
4. **`rust-analyzer` and Salsa:**
   - `rust-analyzer` runs as a resident daemon using Salsa with position-independent mediating queries (item signatures and imports).
   - Edits inside a concrete function body therefore do not invalidate whole-crate name resolution.
   - `rust-analyzer` skips `mir_borrowck`.
   - `carnage-driver` keeps real `rustc` `typeck` and `mir_borrowck` while applying the resident-daemon and early-cutoff architecture.
