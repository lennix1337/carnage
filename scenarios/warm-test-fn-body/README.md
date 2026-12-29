# Warm `test` for a Function-Body-Only Edit

On a **warm `test`** where you change one line inside a leaf function body (`bench-core::compute_score_inner` in a 6-crate workspace), its signature does not change, only 8 of 11 tests can reach it, and no binary needs relinking. Blood's `query-v2` engine runs only the 8 reachable tests (**202.09 ms**, `executed=8 cached=3`).

Spoiler: Cargo recompiles all 5 downstream crates, relinks every test binary, writes 3.1 MB to disk, and runs all 11 tests (**1,321.12 ms**).

[Workspace fixture](../../fixtures/bench-ws/) · [Standalone Rust benchmark](./bench.rs) · [Full benchmarks](../../docs/benchmarks.md)

---

When a concrete `fn` body changes without changing its signature (not generic, `#[inline]`, `const`, `async`, or `impl Trait`), downstream crates never read its body during typecheck. Once `rustc` accepts the new body, you can JIT-compile that single function, atomically swap its slot in a warm test runner, and run only the tests that can reach it.

| Runner (`fixtures/bench-ws`, 6 crates, 11 tests) | p50 | p95 | Disk / Edit | Speedup | Bench |
|---|---:|---:|---:|---:|---|
| `cargo test --workspace` (Rust 1.101.0) | 1,321.12 ms | 1,338.48 ms | +3,130 KB | 1.0x | [bench.rs](./bench.rs) |
| `cargo test --workspace --lib` (Rust 1.101.0) | 1,006.17 ms | 1,039.89 ms | +2,999 KB | 1.3x | [bench.rs](./bench.rs) |
| Blood 0.0.24 (`executed=8 cached=3`) | 202.09 ms | 1,824.52 ms | n/a | 6.5x | [bench.rs](./bench.rs) |
| **`carnage test`** (daemon + Cranelift hot-patch) | **48.02 ms** | **50.40 ms** | **0 KB** | **27.5x** | [bench.rs](./bench.rs) |

Here's how,

## The Waste, and How We Deal With It

### Cargo + downstream crate cascades (`~500 ms`)
**Waste:** Re-reads manifests, checks fingerprints, and recompiles `.rlib` artifacts and test harnesses across all 5 downstream crates (`bench-engine`, `bench-query`, `bench-render`, `bench-api`, `bench-app`) even though `bench-core`'s interface did not change.  
**Fix:** Hash each crate's public interface separately from function bodies ([gate.rs](../../crates/carnage/src/gate.rs)) and run single-crate `rustc` checking on only the edited crate ([check.rs](../../crates/carnage/src/check.rs)).  
**Why it is safe:** Downstream crates only ever depend on signatures for concrete non-inline functions, and any signature, generic, `#[inline]`, `const`, `async`, or macro change falls back to full `cargo test`.  
**Impact:** The AST and BLAKE3 gate runs in **0.36 ms**, skips all 5 downstream crates, and completes real `rustc` typecheck and borrowck in **43.18 ms**.

*Prior art: [Bazel Turbine](https://github.com/google/turbine) (Java-only), [Apple TAPI](https://github.com/apple-oss-distributions/tapi) (link-time `.tbd` stubs), and [Buck2](https://buck2.build/) (not drop-in: Cargo cascades `.rlib` and test rebuilds downstream whenever an upstream crate recompiles).*

### Full LLVM codegen for unchanged code (`~220 ms`)
**Waste:** Lowers the entire edited crate and its downstream test targets through LLVM to emit fresh object files for functions that did not change.  
**Fix:** JIT-compile only the edited function body to native AArch64 machine code with `cranelift-jit` ([cranelift_cache.rs](../../crates/carnage/src/cranelift_cache.rs)) after `rustc` accepts the edit.  
**Why it is safe:** Cranelift runs only after real `rustc` `typeck` and `mir_borrowck` pass, preserving 100% of Rust's soundness checks, while any unsupported construct falls back to `cargo test`.  
**Impact:** Compiles the edited body in **0.41 ms** (**0.30 ms** on cache hit) instead of hundreds of milliseconds of LLVM codegen.

*Prior art: [rustc_codegen_cranelift](https://github.com/rust-lang/rustc_codegen_cranelift) (crate-level codegen, still links binaries on disk), [HotSpot](https://openjdk.org/groups/hotspot/) (method-level JIT), and [V8](https://v8.dev/) (not drop-in: `rustc` has no per-function JIT path for `cargo test`).*

### Linking, macOS codesigning, and disk writes (`~550 ms`, `+3,130 KB/edit`)
**Waste:** Relinks fresh test binaries across the workspace, runs `codesign` on macOS, and writes **+3,130 KB/edit** into `target/`.  
**Fix:** Keep a warm `dlopen` test runner resident inside the daemon ([hot_runner.rs](../../crates/carnage/src/hot_runner.rs)) and atomically swap the edited function's slot pointer via `AtomicUsize::store`.  
**Why it is safe:** The resident runner executes real compiled native code without touching `target/`, so `cargo build` or `cargo test` always detects the modified `.rs` file and links the new body into the final binary.  
**Impact:** Patches the live function pointer in **1.3 us** with **0 linker calls**, **0 codesign calls**, and **0 KB/edit** written to disk.

*Prior art: [Erlang hot code loading](https://www.erlang.org/doc/system/code_loading.html) (module-level pointer swap), [Live++](https://liveplusplus.tech/) (C++ hot-patching), and [mold](https://github.com/rui314/mold) (faster linker, still relinks and writes binaries to disk).*

### Unaffected tests + process startup (`~50 ms`)
**Waste:** Spawns a fresh test binary per crate and runs every test in the workspace, including tests that cannot reach the edited function.  
**Fix:** Traverse the workspace call graph ([callgraph.rs](../../crates/carnage/src/callgraph.rs)) from the edited function and execute only reachable tests inside the resident daemon ([daemon.rs](../../crates/carnage/src/daemon.rs)).  
**Why it is safe:** Any test with no static or transitive call path to the edited function cannot observe a different result from a body-only edit.  
**Impact:** Executes the **8 impacted tests** across 6 crates and skips the **3 unrelated tests** in **33 us**, sustaining **20.57 edits/sec** at **7.7 MB** RSS.

*Prior art: [Blood](https://blood-lang.org/) (`query-v2` dependency-tracked test caching), [Bazel test caching](https://bazel.build/docs/user-manual#test-caching) (target-level, not function-level), and [cargo-nextest](https://nexte.st/) (faster test runner, still compiles and links every affected test binary).*

### How the Final Binary Still Gets Your Edit
**Build and release:** `carnage test` never mutates Cargo's `target/`. Because `target/` still sees the edited `.rs` file as newer than its compiled artifacts, the next `cargo build`, `cargo run`, or `cargo test` always recompiles and links the new body into the final binary.  
**Soundness check:** [bench.rs](./bench.rs) injects a real logic bug (`base.wrapping_add(999)`) into `bench-core::compute_score_inner` and asserts that `carnage test` fails loudly, proving the hot-patched body actually executed.

---

## 100% Accounting of the 48.02 ms Window

Measured on Apple M5 Ultra (`fixtures/bench-ws`, 1-line edit to `bench-core::compute_score_inner`, [full methodology](../../docs/benchmarks.md)):

| Stage | p50 | Share | Implementation |
|---|---:|---:|---|
| AST + BLAKE3 gate | 0.36 ms | 0.7% | `stat` mtime filter + `syn::parse_file` on edited file only |
| Real `rustc` typecheck + borrowck | 43.18 ms | 89.9% | Single-crate `rustc --emit=metadata` (5 downstream crates skipped) |
| Cranelift AArch64 codegen | 0.41 ms | 0.9% | `cranelift-jit` per-function cache (0.30 ms on cache hit) |
| Atomic slot patch | 1.3 us | <0.1% | `AtomicUsize::store` into warm `dlopen` runner (0 linker/codesign calls) |
| Call-graph-scoped tests | 33 us | <0.1% | 8 impacted tests across 6 crates, 3 unrelated tests skipped |
| CLI spawn + Unix socket IPC | ~4.0 ms | 8.3% | Newline-delimited JSON over `/tmp/carnage-<hash>.sock` |
| **Total (`carnage test`)** | **48.02 ms** | **100%** | **27.5x** faster than `cargo test`, **4.21x** faster p50 (**36x** p95) than Blood 0.0.24 |
