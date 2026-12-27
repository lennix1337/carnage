# Real OSS Workspaces: Bottleneck Analysis & Prior Art

This document breaks down why each real OSS workspace in the [README](../README.md#real-oss-workspaces) performed as well as it did under `carnage`, what capped its speedup, and how each bottleneck relates to upstream `rust-lang` work.

All numbers are p50 wall-clock times for a warm 1-line concrete function-body `check` on Apple M5 Ultra with zero project modifications.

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

*(Note: Warm body `carnage` numbers use the warm daemon / resident `carnage-driver`; warm signature edits fail closed to `cargo` in one-shot `oss_bench` and use `SymbolIndex` early cutoff in daemon mode.)*

---

## 1. `ripgrep` (`globset`): 305.88 ms -> 12.27 ms (24.9x)

- **Why it performed so well:**
  - `carnage` bypassed Cargo workspace fingerprinting and skipped 4 downstream crates.
  - Resident nightly `carnage-driver` stayed in RAM, skipped `.rmeta` emission and incremental disk writes, and ran `tcx.typeck` + `tcx.mir_borrowck` on only the edited `LocalDefId` in **0.77 ms**.
  - `globset` is a small crate with few files, so parse + macro-expand + resolve finished in ~11 ms.
- **Why it didn't perform even better:**
  - Even with `typeck + borrowck` at `0.77 ms`, `rustc_driver` still re-parses the crate's signatures and reads upstream `.rmeta` (~11.5 ms) on every check because `rustc` has no persistent in-memory crate graph across invocations.
- **Next unlock:** Persistent in-memory `Session`/AST caching or an upstream `rustc` daemon mode.

## 2. `clap` (`clap_lex`): 420.29 ms -> 44.96 ms (9.4x)

- **Why it performed so well:**
  - `carnage` bypassed Cargo and skipped 6 downstream crates (`clap_builder`, `clap`, etc.), checking only `clap_lex`.
- **Why it didn't perform even better:**
  - Measured on the **stable daemon**, which spawns a fresh `rustc` process per edit (~30–40 ms for process startup, `.rmeta` serialization, crate-level lints, and incremental graph persistence).
- **Next unlock:** Running `clap` with resident nightly `carnage-driver` (same path as `ripgrep`) drops `clap_lex` into the **12–15 ms** band.

## 3. `ratatui` (`ratatui-core`): 1,195.90 ms -> 177.82 ms (6.7x)

- **Why it performed so well:**
  - `carnage` skipped **44 downstream crates** and all Cargo workspace fingerprinting.
- **Why it didn't perform even better:**
  - Measured on the **stable daemon** (fresh `rustc` spawn + full `.rmeta` write + full-crate lints/coherence).
  - `ratatui-core` is a large multi-file crate. Without `carnage-driver`'s sibling-body stubbing (`{ loop {} }`), stable `rustc` still typechecks and lints the full `ratatui-core` crate.
- **Next unlock:** Running `ratatui` with resident nightly `carnage-driver` + sibling-body stubbing cuts the `ratatui-core` body work and `.rmeta` write, targeting **~30–50 ms**.

## 4. `tokio` (`tokio`, 503 files): 605.73 ms -> 188.13 ms (3.2x / 5.4x vs nightly)

- **Why it performed so well:**
  - `carnage` skipped Cargo and 6 downstream crates.
  - `carnage-driver` ran `typeck + borrowck` on `tokio/src/util/rand.rs` in **5.30 ms**.
- **Why it didn't perform even better:**
  - `tokio` is a **503-file monolithic crate** with heavy `#[cfg(...)]` and macro expansion.
  - Even with sibling bodies stubbed to `{ loop {} }` and `typeck + borrowck` taking only **5.30 ms**, `rustc_driver` still pays **~183 ms** on every edit to lex, parse, macro-expand, and name-resolve all 503 files' signatures.
- **Next unlock:**
  - **In user code:** Splitting monolithic crates into smaller crates drops check latency linearly with file count (from ~188 ms toward ~15 ms).
  - **In `rustc` nightly (available today):** `rustc`'s parallel frontend (`-Z threads=8`, enabled by default on `nightly-2026-11-14+`) parallelizes `typeck` and `mir_borrowck` across CPU cores (up to ~40% faster `cargo check` on large leaf crates).
  - **In `carnage` / `rustc`:** Caching macro-expanded ASTs per file or parallelizing parse + expand + resolve.

---

## Upstream `rust-lang` Prior Art

`carnage` is not trying to reinvent `rustc`. Each bottleneck above maps directly to well-known upstream `rust-lang` architecture and active work:

1. **Parallel frontend (`-Z threads=N` / `--jobs-frontend=N`):**
   - Enabled by default on nightly (`nightly-2026-11-14`), parallelizing `typeck`, `mir_borrowck`, and MIR passes across threads (up to ~40% faster `cargo check` on large leaf crates).
   - **What remains serial:** Lexing, parsing, macro expansion, and name resolution (`resolve`) remain largely sequential—which is the exact ~183 ms floor we hit on `tokio`.
2. **Macro-first pipeline (`MacroExpander::fully_expand_fragment`):**
   - `rustc` lexes, parses, and expands macros across the entire crate *before* incremental query tracking begins. Editing one file inside a 503-file crate therefore re-parses and re-expands all 503 files.
3. **`.rmeta` early cutoff & pipelined compilation:**
   - Cargo + `rustc` pipelining emits `.rmeta` early so downstream crates can start before codegen finishes. However, `rustc` still writes `.rmeta` unconditionally on `cargo check` and mixes spans/metadata hashes that trigger downstream Cargo checks on concrete body edits. `carnage` gates this externally via an interface hash (similar to Bazel Turbine and Apple TAPI).
4. **`rust-analyzer` + Salsa:**
   - `rust-analyzer` runs as a resident daemon and uses Salsa with position-independent mediating queries (item signatures + imports) so edits inside a function body do not invalidate whole-crate name resolution. It skips `mir_borrowck`; `carnage-driver` keeps real `rustc` `typeck` + `mir_borrowck` while borrowing the resident-daemon and early-cutoff ideas.
