# Why Rust Doesn't Do This by Default (and Why `carnage` Is Safe)

## 1. Why `rustc` and Cargo Don't Do This by Default

- **Whole-crate language semantics:** Rust allows `macro_rules!`, proc macros, `const fn`, `#[inline]`, generics, `async fn`, and `impl Trait` to leak function bodies into downstream typechecking and monomorphization. `rustc` therefore parses, expands, and hashes the whole crate first.
- **Strict Version Hash (SVH):** `rustc` hashes the crate's HIR (including function bodies) into `.rmeta` and `.rlib` to guarantee ABI/soundness (`E0460`). Decoupling SVH from concrete bodies is not yet a supported `rustc` mode.
- **Batch CLI design:** `rustc` is a one-shot process (not a resident daemon), and Cargo fingerprints whole crates rather than individual function bodies.
- **No stable Rust ABI:** Because `repr(Rust)` has no stable ABI across compiler versions, static linking is the safe default; dynamic linking in dev only works when all crates are compiled by the exact same `rustc` version and flags.

## 2. Why It Is Safe for `carnage`

`rustc` has to handle 100% of Rust. `carnage` only shortcuts the provably isolated subset and **fails closed** on everything else:

1. **Strict fail-closed gate ([gate.rs](../crates/carnage/src/gate.rs)):**
   - Only concrete, non-generic, non-`#[inline]`, non-`const`, non-`async`, non-RPIT function bodies hit the fast path.
   - Touching a signature, generic, `#[inline]`, `const`, `async`, `impl Trait`, macro, `static`, or syntax error immediately falls back to full `cargo` or `bazel`.
2. **Real `rustc` always checks your code:**
   - `carnage` never replaces `typeck` or `mir_borrowck`. Every fast check runs real `rustc` on the edited body and exits non-zero on any type or borrow error.
3. **Production `target/` is never mutated:**
   - Fast checks write only to `~/.cache/carnage/<ws-hash>/scratch/`. Your next `cargo build` or `bazel build` always sees the modified `.rs` file and links the real binary cleanly.
4. **Mechanically verified invariants:**
   - Locked by an 8-state TLA+ spec ([CarnageGate.tla](../specs/CarnageGate.tla)), property/nemesis tests ([nemesis_tests.rs](../crates/carnage/src/nemesis_tests.rs)), and fault-injection tests across `ripgrep`, `clap`, `ratatui`, `tokio`, a 17-crate internal Rust workspace, and `starlift` (0 false greens).

## 3. Prior Art & Ongoing Work in `rust-lang`

- **`rust-analyzer` + Salsa:** Resident daemon + definition-level incremental queries + early cutoff on body edits (skips `mir_borrowck` and codegen).
- **Bazel Turbine (`rules_java`) & Apple TAPI (`.tbd`):** Header-only compilation and early cutoff for Java and C/ObjC/Swift.
- **Bevy (`dynamic_linking`):** Wraps engine dependencies in a single `dylib` crate for sub-second dev relinks.
- **Blood (`blood-lang.org`):** Designed from scratch with definition-level caching (`query-v2`) and explicit boundaries so small edits stay local by default.
- **Upstream `rust-lang`:**
  - **Parallel frontend (`-Z threads` / `--jobs-frontend`):** Enabled by default on nightly (`nightly-2026-11-14+`) for `typeck`, `mir_borrowck`, and MIR.
  - **`rustc_codegen_cranelift`:** Official fast debug backend replacing LLVM codegen in dev.
  - **Faster linkers (`rust-lld`, `mold`, `wild`):** Becoming the default on Linux `x86_64`.
  - **Cargo pipelining & `rustc` incremental queries:** Emits `.rmeta` before codegen finishes and caches per-`LocalDefId` queries.
