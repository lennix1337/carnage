# bloody-rust (`brs`)

Sub-second body-only Rust check and test loop for multi-crate workspaces.

## Architecture

1. **T1 Body-Only Interface Hash Gate** (`crates/brs/src/gate.rs`):
   - Parses `.rs` files with `syn` and splits the BLAKE3 interface hash from isolated private function body hashes.
   - Fails closed to full `cargo check` / `cargo test` on any edit to signatures, `pub` items, `impl Trait` / RPIT, `const fn`, `async fn`, `unsafe fn`, generics, `#[inline]`, macros, or nested `pub`/`impl` items.
   - Skips downstream `rmeta` invalidation and runs direct `rustc --emit=metadata` on only the edited crate.
2. **T2 Warm Resident Worker + Cranelift Cache** (`crates/brs/src/daemon.rs`, `crates/brs/src/cranelift_cache.rs`):
   - Resident Unix-socket daemon (`brs daemon`) keeps workspace metadata, file stamps, call graph, and a Cranelift (`cranelift-jit`) per-function memoized AArch64 codegen cache in RAM (~7.7 MB RSS).
3. **T3 In-Place Atomic Patching + Call-Graph-Scoped Tests** (`crates/brs/src/hot_runner.rs`, `crates/brs/src/callgraph.rs`):
   - Builds a shadow hot-runner dylib once per interface change inside `.brs/hot_runner/`.
   - On a 1-line private body edit: verifies soundness with real `rustc --emit=metadata`, compiles the changed body with Cranelift, atomically patches the function pointer slot in-place (~1.3 us), and executes only call-graph-impacted tests (~33 us).

## Benchmark (Apple M5 Ultra, 6-crate `fixtures/bench-ws`, 1-line private body edit in `bench-core`)

| Tier / Command | p50 (ms) | p95 (ms) | Disk delta / edit | Speedup vs T0 |
| :--- | ---: | ---: | ---: | ---: |
| T0 `cargo check --workspace` | 341.32 | 2863.97 | 0.01 KB | 1.0x |
| T0 `cargo test --workspace --lib` | 1006.17 | 1039.89 | 2999.37 KB | 1.0x |
| T0 `cargo test --workspace` | 1321.12 | 1338.48 | 3130.63 KB | 1.0x |
| T1 `brs check` (standalone) | 48.96 | 52.61 | 0.00 KB | 7.0x |
| T2 `brs check` (warm daemon) | 48.37 | 50.35 | 0.00 KB | 7.1x |
| T3 `brs test` (warm daemon + hot-patch) | **48.02** | **50.40** | **0.00 KB** | **20.9x (lib) / 27.5x (full)** |

## Reproduce

```bash
cargo build --release
cargo test
python3 scripts/bench_all.py
```
