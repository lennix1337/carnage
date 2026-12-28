# `.rmeta` Header Stripping & SVH Early Cutoff

## The Words
- **`.rmeta`:** The metadata file [`rustc`](https://doc.rust-lang.org/rustc/) emits so downstream crates can type-check against a library.
- **SVH ([Strict Version Hash](https://rustc-dev-guide.rust-lang.org/backend/updating-calling-convention.html)):** A hash `rustc` embeds in `.rmeta` and `.rlib` to ensure they match at link time.
- **Early cutoff:** Stopping a rebuild chain as soon as an upstream output hash stays identical.

## The Mental Model
Give downstream crates a header that contains only signatures, not function bodies. When a body changes, the header stays bit-identical and downstream crates hit cache.

## How `carnage` Does It
- `carnage_header` strips concrete function bodies to `{ loop {} }`, removes `#[cfg(test)]` items, and drops unreferenced private helpers before emitting `.rmeta`.
- `carnage-svh-driver` overrides `crate_hash` with a deterministic interface SVH so stripped `.rmeta` and full `.rlib` always match (**0 `E0460`** errors).
- Disables cross-crate stub inlining (`InliningThreshold::Never`) so `{ loop {} }` stubs can never inline into downstream crates.
- Auto-enables [Cranelift](https://cranelift.dev/) on `opt-level=0` (`fastbuild`) when present in sysroot, with a `< 1 ms` pre-check routing `asm!` / `core::arch::` crates straight to LLVM (`CARNAGE_NO_CRANELIFT=1` to opt out; 0% impact on `--release`).

### Literally How It Works (Code Example)

1. **Your source file (`lib.rs`):**
```rust
pub fn add(a: i32, b: i32) -> i32 {
    a.wrapping_add(b) // edit this line anytime
}

#[cfg(test)]
mod tests {
    #[test]
    fn works() { assert_eq!(super::add(1, 2), 3); }
}
```

2. **What `carnage_header` feeds to `rustc --emit=metadata`:**
```rust
pub fn add(a: i32, b: i32) -> i32 { loop {} }
// #[cfg(test)] and unreferenced private fns are stripped -> bit-identical .rmeta SHA-256!
```

3. **Where the early cutoff happens (Bazel vs Cargo):**

**Bazel (automatic via SHA-256 content hashing):**
```text
Edit libA.rs body
  -> Action A1 (carnage_header): emits libA.rmeta (IDENTICAL SHA-256!)
  -> Action B  (downstream crate B): Bazel hashes inputs -> sha256(libA.rmeta) UNCHANGED -> CACHE HIT (SKIPPED!)
  -> Action A2 (Rustc): builds new libA.rlib with your edited body
  -> Final link: links cached libB.rlib + new libA.rlib -> binary runs your new code
```

**Cargo (handled by `carnage daemon`, because Cargo tracks file timestamps):**
```text
Edit libA.rs body
  -> carnage check: AST Isolation Gate sees only a concrete body changed
  -> carnage-driver: type-checks + borrow-checks crate A alone in RAM (0 .rmeta writes, target/ untouched)
  -> Downstream crate B: never invoked at all!
```

4. **Why final link succeeds with 0 `E0460`:**
```bash
# Action A1 (.rmeta) and Action A2 (.rlib) both get the exact same interface SVH:
CARNAGE_SVH_HEX=a1b2c3d4e5f60708 carnage-svh-driver ...
```

## Measured Impact (`starlift`, 2.33M LOC, 80-core RBE)
- Remote compiles per body-only batch: **521 -> 6** (**98.8% less compute**, **87x fewer**)
- Batch wall time: **120.3 s -> 28.7 s** (**4.2x faster**, **76% cut**)
- Verified across **922 Linux + 377 Windows tests** with **0 `E0460`** errors.

## What's the Catch?
- Linkable early cutoff (`.rmeta` + `.rlib` without `E0460`) requires `carnage-svh-driver` (needs `rustc-dev` + `RUSTC_BOOTSTRAP=1` or nightly). Stable `rustc` without the driver is check-only (`--output_groups=metadata`).
- Files using parent-relative `include_str!("../...")` or `#[path = "../..."]` fail closed to unstripped passthrough.
- Disabling inferred cross-crate inlining (`InliningThreshold::Never`) is for dev/test builds only; keep full LLVM inlining for `--release`.

## What Would Replace This Upstream
A `rustc` flag (such as `-Z svh-interface-only`) that derives `.rmeta` and SVH strictly from public signatures while disabling inferred cross-crate inlining of non-`#[inline]` functions in dev builds. See [upstream-wishlist.md](../upstream-wishlist.md).

## Interactions With Other Techniques
- **[`pub` Symbol Pruning](pub-symbol-pruning.md):** Stacks on top of `.rmeta` header stripping to also cut off downstream rebuilds when an unused `pub` signature changes.
- **[AST Isolation Gate](ast-isolation-gate.md):** Uses the same body-stripping rules locally (`carnage check`) and on CI/RBE (`carnage_header`).
- **[Velocity Ratchet](velocity-ratchet.md):** Removing `.rmeta` leaks (large generic/`#[inline]`/`async` bodies) directly raises RBE early-cutoff hit rate.
