# Why Rust Does Not Do This by Default (and Why `carnage` Is Safe)

## 1. Why `rustc` and Cargo Do Not Do This by Default

`rustc` and Cargo compile at crate granularity to support the full Rust language safely.

- **Whole-crate language semantics:** Rust lets `macro_rules!`, proc macros, `const fn`, `#[inline]`, generics, `async fn`, and `impl Trait` leak function bodies into downstream crates. `rustc` must parse, expand, and hash the entire crate first.
- **Strict Version Hash (SVH):** `rustc` hashes the crate HIR, including function bodies, into `.rmeta` and `.rlib` files to enforce ABI soundness (`E0460`). `rustc` does not yet provide a mode that decouples the SVH from concrete function bodies.
- **Batch CLI design:** `rustc` runs as a one-shot process rather than a resident daemon. Cargo fingerprints whole crates instead of individual function bodies.
- **No stable Rust ABI:** `repr(Rust)` has no stable ABI across compiler versions, so static linking is the safe default. Dynamic linking in development works only when the exact same `rustc` version and flags compile every crate.

## 2. Why This Is Safe for `carnage`

`rustc` must handle 100% of Rust. `carnage` accelerates only the provably isolated subset and **fails closed** on everything else.

1. **Fail-closed AST gate ([gate.rs](../crates/carnage/src/gate.rs)):**
   Only concrete, non-generic, non-`#[inline]`, non-`const`, non-`async`, non-RPIT function bodies enter the fast path.
   Any edit to a signature, generic, `#[inline]`, `const`, `async`, `impl Trait`, macro, `static`, or syntax error immediately reverts to full `cargo` or `bazel`.
2. **Real `rustc` checks every edit:**
   `carnage` never replaces `typeck` or `mir_borrowck`.
   Every fast check runs real `rustc` on the edited concrete function body and exits non-zero on any type or borrow error.
3. **Production `target/` never changes on fast checks:**
   Fast checks write only to `~/.cache/carnage/<ws-hash>/scratch/`.
   Your next `cargo build` or `bazel build` reads the modified `.rs` file and links the real binary.
4. **Mechanically verified invariants:**
   Pure-Rust exhaustive BFS model checks (`CarnageGate` with 8 reachable states and `TestBaseline`) and property/nemesis tests in [nemesis_tests.rs](../crates/carnage/src/nemesis_tests.rs) lock these invariants.
   Fault-injection tests verify 0 false greens across `ripgrep`, `clap`, `ratatui`, `tokio`, a 17-crate internal Rust workspace, and `starlift`.

## 3. Prior Art and Ongoing Work in `rust-lang`

Several build systems and compiler efforts target the same crate-granularity bottleneck.

- **`rust-analyzer` and Salsa:** This resident daemon uses definition-level incremental queries with early cutoff on body edits, skipping `mir_borrowck` and codegen.
- **Bazel Turbine (`rules_java`) and Apple TAPI (`.tbd`):** Both tools generate header-only interfaces to achieve early cutoff for Java, C, Objective-C, and Swift.
- **Bevy (`dynamic_linking`):** This feature wraps engine dependencies in a single `dylib` crate to produce sub-second development relinks.
- **Blood (`blood-lang.org`):** Blood uses definition-level caching (`query-v2`) and explicit boundaries so small edits remain local by default.
- **Upstream `rust-lang`:**
  - **Parallel frontend (`-Z threads` / `--jobs-frontend`):** Nightly builds (`nightly-2026-11-14+`) enable parallel `typeck`, `mir_borrowck`, and MIR by default.
  - **`rustc_codegen_cranelift`:** This official debug backend replaces LLVM codegen during development.
  - **Faster linkers (`rust-lld`, `mold`, `wild`):** `rust-lld` is becoming the default linker on Linux `x86_64`.
  - **Cargo pipelining and `rustc` incremental queries:** Cargo emits `.rmeta` before codegen finishes, and `rustc` caches queries per `LocalDefId`.
