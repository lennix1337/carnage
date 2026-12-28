# AST Isolation Gate & Resident `carnage check`

## The Words
- **AST (Abstract Syntax Tree):** The parsed structure of a `.rs` file before type checking.
- **Concrete function body:** A normal `fn` that is not generic, `#[inline]`, `const`, `async`, or `impl Trait`.
- **Fail closed:** Fall back to full `cargo` whenever an edit might affect another crate.

## The Mental Model
Never recompile the world for a change the world cannot see. If you only edit inside a concrete function body, no downstream crate can observe the change.

## How `carnage` Does It
- Parses the edited `.rs` file with [`syn`](https://docs.rs/syn) (a Rust syntax parser) and compares its interface fingerprint against the last build.
- If only concrete bodies changed, runs real [`rustc`](https://doc.rust-lang.org/rustc/) `typeck` + `mir_borrowck` in RAM via `carnage-driver` with zero `.rmeta` writes and never mutates `target/`.
- If any signature, generic, `#[inline]`, `const`, `async`, macro, or syntax error changed, fails closed to [`cargo`](https://doc.rust-lang.org/cargo/).

### Literally How It Works (Code Example)

Starting code:
```rust
pub fn validate_name(name: &str) -> bool {
    !name.is_empty()
}
```

**Edit A — Body-only edit (Fast path: 12–60 ms, skips downstream crates):**
```diff
 pub fn validate_name(name: &str) -> bool {
-    !name.is_empty()
+    !name.is_empty() && !name.contains("..")
 }
```
The signature did not change, so no downstream crate can observe this edit.

**Edit B — Signature edit (Fails closed: runs full `cargo check`):**
```diff
-pub fn validate_name(name: &str) -> bool {
+pub fn validate_name(name: &str) -> Result<(), &'static str> {
```
The return type changed, so downstream callers might break. `carnage` falls back to `cargo`.

## How the Runtime Still Gets Your Change
Skipping downstream recompilation only skips **re-checking** downstream crates, never running stale code:
- **`carnage check`:** Checks types and borrows in RAM (`12–60 ms`) without touching `target/`.
- **`carnage test`:** Compiles only the edited function and swaps its trampoline pointer in RAM so downstream callers run the new code immediately ([jit-hot-patching.md](jit-hot-patching.md)).
- **`cargo build` / Bazel RBE:** Recompiles only your edited crate's `.rlib`; cached downstream `.rlib`s link against the new `.rlib` at final link time, so the binary runs your new code.

## Measured Impact
- `ripgrep` (`globset`): **305.9 ms -> 12.3 ms** (**24.9x faster**, 96% cut)
- Internal Rust workspace (17 crates): **2,800 ms -> 60 ms** (**46x faster**, 98% cut)
- Soundness: **0 false greens** (always runs real `rustc` type and borrow checking).

## What's the Catch?
- Only concrete function bodies hit the fast path. Edits to signatures, generics, `#[inline]`, `const`, `async`, macros, or `impl Trait` fail closed to `cargo`.
- Large monolithic crates (like `tokio`'s 503-file crate) still spend ~183 ms parsing signatures before `typeck` starts.
- The 12–15 ms resident RAM driver requires nightly `rustc-dev` (stable falls back to ~45 ms one-shot `rustc`).

## What Would Replace This Upstream
A persistent `rustc` daemon / query server that keeps `SessionGlobals`, AST/HIR, and `TyCtxt` resident in RAM across `cargo check` runs without writing `.rmeta` to disk. See [upstream-wishlist.md](../upstream-wishlist.md).

## Interactions With Other Techniques
- **[JIT Hot-Patching](jit-hot-patching.md):** Uses this exact gate to decide whether a body edit can hot-patch in RAM (`69 ms`) or must fall back to scoped `cargo test`.
- **[Velocity Ratchet](velocity-ratchet.md):** Extracting `*_inner` helpers and splitting monoliths keeps more edits on this gate's fast path and cuts the ~183 ms parse floor.
- **[`.rmeta` Early Cutoff](rmeta-early-cutoff.md):** Shares the same concrete-body isolation rules for CI and Bazel RBE.
