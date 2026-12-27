# Generics, `const`, `async`, and `impl Trait` (RPIT)

On a warm edit to a **generic**, `const`, `async`, or `impl Trait` (RPIT) function, changing one line inside the body can change downstream types, trait bounds, or generated code. Blood avoids this by requiring explicit boundary types and effect clauses that keep inference local to each definition.

In Rust, all four features leak function bodies across crate boundaries through `.rmeta`.

[Rust benchmark](bench.rs) · [Fail-closed gate](../../crates/carnage/src/gate.rs) · [Sibling stubber](../../crates/carnage-driver/src/stub.rs)

---

Concrete non-inline functions only publish their signatures in `.rmeta`, which is why [`carnage`](../../crates/carnage/) can check a body edit in **15.4 ms** without touching downstream crates. Generics, `const fn`, `async fn`, and RPIT break that boundary because `rustc` must expose MIR, hidden return types, or auto-trait proofs to callers in other crates.

Today, `carnage` fails closed in [`gate.rs`](../../crates/carnage/src/gate.rs): `check_sig_and_body_eligibility` rejects any function with generic parameters, a `where` clause, `const`, `async`, or `impl Trait`, hashing its entire body into `interface_hash` so any edit falls back to full `cargo`. [`stub.rs`](../../crates/carnage-driver/src/stub.rs) applies the same fail-closed rule in `can_stub_fn` so sibling stubbing never hides an opaque type or CTFE body.

| Feature | Leaks into `.rmeta` | Downstream impact of a body edit | `carnage` today |
|---|---|---|---|
| **Concrete `pub fn`** | Signature only (`12.9 KB`) | None during `check` | Fast path (private) / fallback (`pub`) |
| **Generic `fn<T>`** | Full MIR in `.rlib` (`407.5 KB`, **31.5x**) | Downstream re-monomorphizes codegen | Fail-closed fallback (`gate.rs`) |
| **`const fn`** | Full MIR even on `check` (`465.7 KB`, **38.3x**) | CTFE value changes downstream types | Fail-closed fallback (`gate.rs`) |
| **`async fn`** | Coroutine MIR + witnesses (`543.5 KB`, **44.6x**) | Locals across `.await` change `Send`/`Sync` | Fail-closed fallback (`gate.rs`) |
| **RPIT (`impl Trait`)** | Hidden type + auto-traits (`25.7 KB`, **2.1x**) | Hidden concrete type changes `Send`/`Sync` | Fail-closed fallback (`gate.rs`) |

Here is why each leaks, and the architectural path to contain it.

```rust
// Local: body stays out of .rmeta (12.2 KB)
pub fn price(qty: u64) -> u64 {
    if qty >= 10 { 20 } else { 25 }
}

// Leaks: body MIR or hidden type encoded into .rmeta (up to 543.5 KB)
pub fn price_generic<T: Copy + Into<u64>>(qty: T) -> u64 { qty.into() * 20 }
pub const fn price_const(qty: u64) -> u64 { if qty >= 10 { 20 } else { 25 } }
pub async fn price_async(qty: u64) -> u64 { if qty >= 10 { 20 } else { 25 } }
pub fn price_rpit(qty: u64) -> impl Copy { if qty >= 10 { 20u64 } else { 25u64 } }
```

## The Leakage, and the Architectural Path

### Generics and Monomorphization (`407.5 KB` `.rlib` metadata, **31.5x** concrete)
**Waste:** Rust monomorphizes generic functions in every downstream crate that instantiates them, so `rustc` serializes their full MIR into `lib.rmeta` inside every `.rlib` and re-runs downstream LLVM codegen on every body edit.  
**Fix:** Keep generic shims thin and delegate non-polymorphic logic to concrete helper functions or `dyn Trait` boundaries, while advancing `rustc` polymorphization (`-Z polymorphize`) so type-independent MIR is compiled once in the defining crate.  
**Why it is safe:** Concrete helpers and `dyn Trait` vtables fix the ABI at the crate boundary, and polymorphization only shares machine code across type parameters that do not affect layout or dispatch.  
**Impact:** Keeps crate metadata near the **12.9 KB** concrete baseline and cuts **~35%** of downstream rebuild time on generic-heavy crates (from **44.02 ms** down to **32.61 ms** in [bench.rs](bench.rs)).

*Prior art: [rustc polymorphization](https://rustc-dev-guide.rust-lang.org/backend/monomorph.html#polymorphization) (nightly `-Z polymorphize`), [Swift witness tables](https://github.com/swiftlang/swift/blob/main/docs/Generics.rst) (resilient generic ABI), and [Blood](https://blood-lang.org/) (explicit boundary types with definition-level invalidation).*

### `const fn` and CTFE (`465.7 KB` `check` `.rmeta`, **38.3x** concrete)
**Waste:** Downstream crates can evaluate `pub const fn` inside type-level expressions such as array lengths (`[u8; upstream::size()]`), forcing `rustc` to serialize full CTFE MIR into `.rmeta` even during `cargo check` and invalidating downstream typechecking on any body edit.  
**Fix:** Separate compile-time evaluation from runtime bodies by exposing evaluated `pub const` values or thin `const` wrappers over isolated CTFE kernels, and in the compiler track per-item CTFE result hashes so downstream crates only re-check when an evaluated constant actually changes.  
**Why it is safe:** Downstream typechecking depends on the evaluated constant value and its const-panic behavior, not on untouched internal steps of the `const fn` body, provided the evaluated result is verified unchanged.  
**Impact:** Eliminates **+380.3 KB** of check-time `.rmeta` bloat per 64 functions and avoids **+18%** check-time overhead (**91.56 ms** vs **77.75 ms** in [bench.rs](bench.rs)).

*Prior art: [Zig comptime](https://ziglang.org/documentation/master/#comptime) (lazy per-call evaluation), [C++ `consteval`](https://en.cppreference.com/w/cpp/language/consteval) (explicit compile-time-only boundary), and [rustc Miri/CTFE](https://rustc-dev-guide.rust-lang.org/const-eval.html) (query-cached constant evaluation).*

### `async fn` and Auto-Trait Leakage (`543.5 KB` `check` `.rmeta`, **44.6x** concrete)
**Waste:** Every `async fn` desugars into an anonymous state machine whose `Send` and `Sync` auto-traits are inferred from every local variable live across an `.await` point, forcing `rustc` to encode coroutine MIR and generator witnesses into `.rmeta` even on `cargo check`.  
**Fix:** Seal cross-crate async boundaries with explicit `Send` bounds (via `impl Future<Output = T> + Send` or boxed `Pin<Box<dyn Future<Output = T> + Send>>`) or effect-typed signatures like Blood's algebraic effect clauses, so callers rely only on declared bounds instead of peeking into the state machine.  
**Why it is safe:** When the boundary explicitly commits to `Send` or a `dyn Future` ABI, holding a `!Send` local across `.await` fails locally inside the defining function instead of silently breaking downstream crates.  
**Impact:** Prevents **44.6x** check `.rmeta` inflation (**543.5 KB** vs **12.2 KB**) and cuts **+50%** two-crate check latency (**116.48 ms** vs **77.75 ms** in [bench.rs](bench.rs)).

*Prior art: [Blood algebraic effects](https://blood-lang.org/) (explicit effect rows keep suspension and capability inference local), [Rust Return Type Notation (RFC 3654)](https://rust-lang.github.io/rfcs/3654-return-type-notation.html), and [`trait-variant`](https://crates.io/crates/trait-variant).*

### `impl Trait` (RPIT) and Opaque Hidden Types (`25.7 KB` `check` `.rmeta`, **2.1x** concrete)
**Waste:** Return-position `impl Trait` hides the concrete type name from callers while still leaking its layout, lifetimes, and auto-traits (`Send`, `Sync`, `Unpin`) through `.rmeta`, so changing the returned iterator or closure in the body can break downstream `Send` bounds without altering the signature.  
**Fix:** Use named concrete return types, explicit `+ Send + Sync` bounds on sealed opaque interfaces, or `Box<dyn Trait>` at crate boundaries so downstream crates never depend on auto-trait leakage from an unstated hidden type.  
**Why it is safe:** Removing auto-trait leakage makes the written signature the complete contract between caller and callee, matching Blood's explicit boundary types.  
**Impact:** Cuts **2.1x** check `.rmeta` overhead (**25.7 KB** vs **12.2 KB**) and **+26%** two-crate check latency (**97.77 ms** vs **77.75 ms** in [bench.rs](bench.rs)), while turning downstream auto-trait breakage into a local error.

*Prior art: [Rust RFC 1951 (impl Trait)](https://rust-lang.github.io/rfcs/1951-expand-impl-trait.html) (documents auto-trait leakage as a known trade-off), [OCaml `.mli` abstract types](https://ocaml.org/manual/moduleexamples.html) (strict interface hiding), and [Blood](https://blood-lang.org/) (explicit boundary types).*

---

## Measured `.rmeta` and Rebuild Impact

Standalone benchmark ([bench.rs](bench.rs), `rustc 1.101.0`, 64 `pub fn` items per crate, comparing 2-op vs 16-op bodies, p50 of 5 runs):

| Variant | `check` `.rmeta` (2 ops) | `check` `.rmeta` (16 ops) | `.rlib` `lib.rmeta` (16 ops) | 2-crate `check` | Downstream `build` |
|---|---:|---:|---:|---:|---:|
| **concrete** | 11,128 B | 12,174 B | 12,944 B | 77.75 ms | 32.61 ms |
| **generic** | 18,644 B | 19,816 B | **407,472 B** | 77.60 ms | **44.02 ms** |
| **`const fn`** | 85,439 B | **465,703 B** | **466,480 B** | **91.56 ms** | 39.18 ms |
| **`async fn`** | 170,692 B | **543,502 B** | **545,792 B** | **116.48 ms** | **44.98 ms** |
| **RPIT** | 24,545 B | 25,742 B | 26,528 B | **97.77 ms** | 40.49 ms |

In the same run, [bench.rs](bench.rs) verifies three 1-line body-only edits (identical signature, upstream compiles cleanly) that break downstream compilation: `const fn` changing `[u8; upstream::size()]`, `async fn` holding `Rc` across `.await` under a downstream `Send` bound, and RPIT capturing `Rc` in a returned `impl Iterator` under a downstream `Send` bound.
