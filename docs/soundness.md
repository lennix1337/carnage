# Safety & Soundness Guarantees

`carnage` follows one invariant: **zero false-green passes**. Every fast-path shortcut is strictly fail-closed and backed by real `rustc` type checking and borrow checking.

## 1. Fail-Closed Soundness Decision Tree

All interface-isolation logic lives in [crates/carnage/src/gate.rs](../crates/carnage/src/gate.rs) (11 unit tests):

```text
mtime + len scan (skips unchanged files in < 1 ms)
 ├─ File deleted, added, or syntax error? ───────────▶ Full cargo fallback
 ├─ interface_hash changed?
 │   (signature, visibility change,
 │    impl Trait / RPIT, const fn, async fn, unsafe fn,
 │    generics, where clause, #[inline], #[no_mangle],
 │    macro_rules!, nested impl / pub item) ─────────▶ Full cargo fallback
 └─ Only eligible concrete fn or inherent method body changed:
     ├─ Real rustc typeck + mir_borrowck fails? ─────▶ Exact rustc error (exit 1)
     ├─ `carnage check` ─────────────────────────────────▶ Done (0 downstream rmeta touched)
     └─ `carnage test`:
         ├─ Test baseline unverified / prior failure? ─▶ Full cargo test fallback
         ├─ Cranelift-eligible body ─────────────────▶ JIT + atomic patch + scoped tests
         └─ Unsupported body construct ──────────────▶ Full cargo test fallback
```

## 2. `StubbingFileLoader` Soundness (`carnage-driver`)

In [crates/carnage-driver/src/stub.rs](../crates/carnage-driver/src/stub.rs), unchanged sibling `.rs` files are cached in RAM with eligible concrete function bodies replaced by `{ loop {} }` (which has type `!`, coercing to any concrete return type).

`StubbingFileLoader` **never** stubs:
- The edited file itself (always read verbatim from disk).
- Any `const fn` (may be evaluated during type checking).
- Any `async fn` (auto-traits `Send`/`Sync` of the returned `impl Future` depend on locals held across `.await`).
- Any function with `impl Trait` / RPIT in its signature (hidden opaque type is inferred from the body).
- Any function body containing `macro_rules!`, `impl` blocks, or nested `pub` items.

## 3. Verified Fault-Injection Matrix

Every failure class below is mechanically tested in unit tests (`cargo test --workspace`, `cargo +nightly test --manifest-path crates/carnage-driver/Cargo.toml`) and end-to-end in [examples/src/bin/bench.rs](../examples/src/bin/bench.rs):

| Injected Fault | Expected Behavior | Verified |
|---|---|:---:|
| Type error inside private body | Fails with exact `rustc` `mismatched types` error | Yes |
| Borrow-checker error inside private body | Fails inside `carnage-driver` `mir_borrowck` | Yes |
| Logic bug inside private body | All 8/8 call-graph-impacted tests fail in hot runner | Yes |
| Signature edit | Triggers `fallback-full` | Yes |
| Concrete `pub fn` body edit (same signature) | Isolated `BodyOnly` (`gate.rs` + `nemesis_tests.rs`) | Yes |
| `pub fn` signature / visibility edit | Triggers `fallback-full` | Yes |
| Fresh daemon / prior failed test on no-change `test` | Forces full `cargo test` (`TestSession`) | Yes |
| `impl Trait` / RPIT body edit | Triggers `fallback-full` | Yes |
| `const fn` edit | Triggers `fallback-full` | Yes |
| Generic `fn` edit | Triggers `fallback-full` | Yes |
| `#[inline]` `fn` edit | Triggers `fallback-full` | Yes |
| `macro_rules!` edit | Triggers `fallback-full` | Yes |
| Nested `impl` inside private body | Triggers `fallback-full` | Yes |
| Syntax error | Fails closed to `cargo` | Yes |

## 4. Current PoC Limits & Next Frontier

- **Nightly ABI for `carnage-driver`**: `carnage-driver` links against nightly `rustc_private`, so it activates automatically only when the workspace uses the matching nightly toolchain. On stable workspaces, `carnage daemon` transparently falls back to isolated `rustc --emit=metadata`.
- **T3 Cranelift lowering scope**: `cranelift_cache.rs` currently lowers `(i64, ...) -> i64` bodies directly to AArch64 and falls back to `cargo test` for richer signatures. Routing `tcx.optimized_mir(def_id)` straight into `rustc_codegen_cranelift` will generalize hot-patching to arbitrary Rust types.
- **Call-graph precision**: `callgraph.rs` currently resolves call edges from `syn` ASTs (including macro token trees like `assert_eq!`). Upgrading to `tcx` `DefId` edges will handle trait-object and function-pointer dispatch without conservative over-selection.
