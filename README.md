# bloody-rust (`brs`)

Sub-second body-only Rust check and test loop for multi-crate workspaces without sacrificing Rust's soundness.

## Architecture

1. **T1 Body-Only Interface Hash Gate** (`crates/brs/src/gate.rs`, `crates/brs/src/check.rs`):
   - Parses edited `.rs` files with `syn` and splits a BLAKE3 `interface_hash` from isolated private function/method body hashes.
   - Fails closed to full `cargo check` / `cargo test` on any edit to signatures, `pub` items, `impl Trait` / RPIT, `const fn`, `async fn`, `unsafe fn`, generics, `#[inline]`, macros, nested `pub`/`impl` items, or syntax errors.
   - Captures exact workspace `rustc` arguments and `CARGO_*`/`OUT_DIR` env vars via `RUSTC_WORKSPACE_WRAPPER`, skips downstream `rmeta` invalidation, and replays single-crate `rustc --emit=metadata` with an isolated `.brs/scratch/incr/` cache.
2. **T2 Warm Resident Worker + Cranelift Cache** (`crates/brs/src/daemon.rs`, `crates/brs/src/cranelift_cache.rs`):
   - Persistent Unix-socket daemon (`brs daemon`) keeps workspace metadata, mtime stamps, call graph, and a Cranelift (`cranelift-jit`) AArch64 per-function memoized codegen cache in RAM (~8–32 MB RSS).
3. **T3 In-Place Atomic Patching + Call-Graph-Scoped Tests** (`crates/brs/src/hot_runner.rs`, `crates/brs/src/callgraph.rs`):
   - Compiles a shadow hot-runner dylib once per interface change inside `.brs/hot_runner/`.
   - On a 1-line private body edit: verifies soundness with real `rustc`, compiles the changed body with Cranelift (~0.4 ms), patches the function pointer slot atomically (~1.3 us), and runs only call-graph-impacted tests (~33 us) with 0 KB/edit disk growth.
4. **T4 Resident `rustc_driver` Worker + Sibling Body Stubbing** (`crates/brs-driver/`):
   - Optional nightly `rustc_private` worker kept resident by `brs daemon`.
   - Uses a RAM-cached `StubbingFileLoader` to replace unchanged concrete sibling bodies with `{ loop {} }` (preserving `const`, `async`, RPIT, and macros verbatim), stops at `Callbacks::after_expansion`, runs `tcx.typeck(def_id)` and `tcx.mir_borrowck(def_id)` on only the edited `LocalDefId`, and skips coherence, other items, lints, `rmeta` encoding, and cache serialization.

## Benchmarks (Apple M5 Ultra, 1-Line Private Body Edit)

### Multi-Crate Edit-to-Check & Edit-to-Test (`fixtures/bench-ws`, 6 crates)

| Tier / Command | p50 (ms) | p95 (ms) | Disk delta / edit | Speedup vs T0 |
| :--- | ---: | ---: | ---: | ---: |
| T0 `cargo check --workspace` | 341.32 | 2863.97 | 0.01 KB | 1.0x |
| T0 `cargo test --workspace --lib` | 1006.17 | 1039.89 | 2999.37 KB | 1.0x |
| T0 `cargo test --workspace` | 1321.12 | 1338.48 | 3130.63 KB | 1.0x |
| T1 `brs check` (standalone) | 48.96 | 52.61 | 0.00 KB | 7.0x |
| T2 `brs check` (warm daemon) | 48.37 | 50.35 | 0.00 KB | 7.1x |
| T3 `brs test` (daemon + Cranelift hot-patch) | **48.02** | **50.40** | **0.00 KB** | **20.9x (lib) / 27.5x (full)** |

### Real OSS Workspaces (`brs` vs `cargo check --workspace`)

| OSS Repo | Crates / `.rs` | Skipped Rdeps | Without `brs` (`cargo check --workspace`) | With `brs` (stable daemon) | With `brs-driver` (nightly targeted + stubbing) | Peak Speedup |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: |
| **BurntSushi/ripgrep** (`globset/src/glob.rs`) | 10 / 81 | 4 | 305.88 ms (575.94 ms nightly) | 51.96 ms | **12.27 ms** (`typeck+borrowck` 0.77 ms) | **46.9x** |
| **clap-rs/clap** (`clap_lex/src/lib.rs`) | 8 / 119 | 6 | 420.29 ms | **44.96 ms** | — | **9.35x** |
| **ratatui/ratatui** (`ratatui-core`) | 45 / 234 | 44 | 1195.90 ms | **177.82 ms** | — | **6.73x** |
| **tokio-rs/tokio** (`tokio/src/util/rand.rs`) | 7 / 503 | 6 | 605.73 ms (1022.99 ms nightly) | 403.44 ms | **188.13 ms** (`typeck+borrowck` 5.30 ms) | **5.44x** |

## Quickstart

```bash
# Build & install brs (+ optional nightly brs-driver) to ~/.local/bin
./scripts/install.sh

# Verify setup
brs doctor

# Start warm daemon for any Rust workspace
brs daemon -w /path/to/workspace &

# Run sub-second body-only checks & hot-patched tests
brs check -w /path/to/workspace
brs test  -w /path/to/workspace

# Reproduce the full T0-T3 benchmark and soundness matrix
python3 scripts/bench_all.py
```
