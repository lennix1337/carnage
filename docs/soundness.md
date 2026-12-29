# Safety and Soundness Guarantees

`carnage` enforces one invariant: **zero false-green passes**.
Every fast-path shortcut fails closed and runs real `rustc` type checking and borrow checking.

## 1. Fail-Closed Soundness Decision Tree

[crates/carnage/src/gate.rs](../crates/carnage/src/gate.rs) implements all interface-isolation checks and verifies them with 40 unit tests.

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

In [crates/carnage-driver/src/stub.rs](../crates/carnage-driver/src/stub.rs), `StubbingFileLoader` caches unchanged sibling `.rs` files in RAM.
It replaces each eligible concrete function body with `{ loop {} }`, which has type `!` and coerces to any concrete return type.

`StubbingFileLoader` **never** stubs these items:
- **The edited file:** The loader always reads the edited file verbatim from disk.
- **Any `const fn`:** The compiler may evaluate a `const fn` during type checking.
- **Any `async fn`:** Locals held across `.await` determine the `Send` and `Sync` auto-traits of the returned `impl Future`.
- **Any function with `impl Trait` or RPIT in its signature:** The compiler infers the hidden opaque type from the function body.
- **Any function body containing `macro_rules!`, `impl` blocks, or nested `pub` items:** These items affect crate-wide resolution or downstream crates.

## 3. Verified Fault-Injection Matrix

The workspace unit tests (`cargo test --workspace`), driver tests (`cargo +nightly test --manifest-path crates/carnage-driver/Cargo.toml`), and [examples/src/bin/bench.rs](../examples/src/bin/bench.rs) test every failure class below.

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
| `Cargo.toml`, `Cargo.lock`, `.cargo/config[.toml]`, `rust-toolchain[.toml]`, `build.rs`, new `tests/` or `src/bin/` target, or `RUSTFLAGS` / `CARGO_PROFILE_DEV_*` edit | Fails closed to `fallback-full` (`build_inputs.rs`, `0.30 ms` release `gate_ms` p50; adapted from [`t3dotgg/lust-lang`](https://github.com/t3dotgg/lust-lang) §1.1 full build-input graph key) | Yes |

## 4. Current PoC Limits and Next Frontier

Three current implementation limits cause `carnage` to revert to `cargo` or run extra tests.

- **Nightly ABI for `carnage-driver`:** `carnage-driver` links to nightly `rustc_private`, so it activates only when the workspace uses the matching nightly toolchain. On stable workspaces, `carnage daemon` reverts to isolated `rustc --emit=metadata`.
- **T3 Cranelift lowering scope:** `cranelift_cache.rs` lowers `(i64, ...) -> i64` concrete function bodies directly to AArch64 and reverts to `cargo test` for richer signatures. Routing `tcx.optimized_mir(def_id)` directly to `rustc_codegen_cranelift` will extend hot-patching to arbitrary Rust types.
- **Call-graph precision:** `callgraph.rs` resolves call edges from `syn` ASTs, including macro token trees such as `assert_eq!`. Upgrading to `tcx` `DefId` edges will handle trait-object and function-pointer dispatch without conservative over-selection.
