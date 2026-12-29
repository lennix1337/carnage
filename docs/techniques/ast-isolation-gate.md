# AST Isolation Gate & Resident `carnage check`

The AST Isolation Gate compares the parsed interface of an edited file against the last build. It routes edits inside a concrete function body to a resident `rustc` process.

## Terms

- **AST (Abstract Syntax Tree):** The parsed syntax tree of a `.rs` file before type-checking.
- **Concrete function body:** The body of a non-generic `fn` that is not `#[inline]`, `const`, `async`, or `impl Trait`.
- **Fail closed:** Defer to full `cargo` whenever an edit can affect a downstream crate.

## Core Rule

Do not recompile downstream crates for a change that no downstream crate can observe. When an edit stays inside a concrete function body, no downstream crate can observe the change.

## How `carnage` Runs the Gate

`carnage` validates the AST diff before invoking the compiler.

- `carnage` parses the edited `.rs` file with [`syn`](https://docs.rs/syn) and compares its interface fingerprint against the previous build.
- When only a concrete function body changes, `carnage-driver` runs real [`rustc`](https://doc.rust-lang.org/rustc/) `typeck` and `mir_borrowck` in RAM. This path writes zero `.rmeta` files and never mutates `target/`.
- When a signature, generic, `#[inline]`, `const`, `async`, macro, or syntax error changes, `carnage` fails closed to [`cargo`](https://doc.rust-lang.org/cargo/).

### Code Example

Starting code:
```rust
pub fn validate_name(name: &str) -> bool {
    !name.is_empty()
}
```

**Edit A: Concrete function body edit (fast path: 12–60 ms, skips downstream crates):**
```diff
 pub fn validate_name(name: &str) -> bool {
-    !name.is_empty()
+    !name.is_empty() && !name.contains("..")
 }
```
The signature stays unchanged, so no downstream crate can observe this edit.

**Edit B: Signature edit (fails closed to full `cargo check`):**
```diff
-pub fn validate_name(name: &str) -> bool {
+pub fn validate_name(name: &str) -> Result<(), &'static str> {
```
The return type changes, so downstream callers can break. `carnage` fails closed to `cargo`.

## How the Runtime Executes the Change

Skipping downstream checks omits redundant type-checking and never executes stale machine code.

- **`carnage check`:** `carnage-driver` verifies types and borrows in RAM (`12–60 ms`) without modifying `target/`.
- **`carnage test`:** `carnage` compiles only the edited function and updates its trampoline slot in RAM. Downstream callers execute the new code immediately ([jit-hot-patching.md](jit-hot-patching.md)).
- **`cargo build` and Bazel RBE:** The build recompiles only the `.rlib` of the edited crate. At final link time, cached downstream `.rlib` archives link against the new `.rlib` so the binary executes the new code.

## Measured Impact

- `ripgrep` (`globset`): **305.9 ms -> 12.3 ms** (**24.9x faster**, 96% reduction)
- Internal Rust workspace (17 crates): **2,800 ms -> 60 ms** (**46x faster**, 98% reduction)
- Soundness: **0 false greens** because `carnage-driver` always executes real `rustc` type-checking and borrow-checking.

## Constraints and Trade-offs

Three limits bound the AST Isolation Gate.

- Only edits inside a concrete function body take the fast path. Edits to signatures, generics, `#[inline]`, `const`, `async`, macros, or `impl Trait` fail closed to `cargo`.
- Large monolithic crates (such as the 503-file `tokio` crate) still spend ~183 ms parsing signatures before `typeck` begins.
- The 12–15 ms resident RAM driver requires nightly `rustc-dev`. Stable `rustc` defers to a ~45 ms one-shot `rustc` invocation.

## Upstream Replacement

A persistent `rustc` daemon or query server would replace this gate. That server would hold `SessionGlobals`, AST/HIR, and `TyCtxt` in RAM across `cargo check` runs without writing `.rmeta` to disk. See [upstream-wishlist.md](../upstream-wishlist.md).

## Interactions With Other Techniques

- **[JIT Hot-Patching](jit-hot-patching.md):** `carnage test` uses this gate to route concrete function body edits to RAM hot-patching (`69 ms`). All other edits fail closed to scoped `cargo test`.
- **[Velocity Ratchet](velocity-ratchet.md):** Extracting `*_inner` helpers and splitting monolithic crates routes more edits to this gate and lowers the ~183 ms parse floor.
- **[`.rmeta` Early Cutoff](rmeta-early-cutoff.md):** CI and Bazel RBE enforce the same concrete function body isolation rules.
