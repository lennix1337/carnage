# `.rmeta` Header Stripping & `SVH` Early Cutoff

`carnage_header` strips concrete function bodies before `rustc` emits `.rmeta` so downstream crates hit build cache on body-only edits.

## Terms

- **`.rmeta`:** The metadata file that [`rustc`](https://doc.rust-lang.org/rustc/) emits so downstream crates can type-check against a library.
- **`SVH` ([Strict Version Hash](https://rustc-dev-guide.rust-lang.org/backend/updating-calling-convention.html)):** A hash that `rustc` embeds in `.rmeta` and `.rlib` to verify they match at link time.
- **Early cutoff:** Stopping a rebuild chain as soon as an upstream output hash stays identical.

## Core Rule

Give downstream crates a header that contains only signatures and omits concrete function bodies. When a concrete function body changes, the header stays bit-identical and downstream crates hit cache.

## How `carnage` Strips Headers and Matches `SVH`

`carnage_header` and `carnage-svh-driver` separate interface metadata from machine-code generation.

- `carnage_header` replaces each concrete function body with `{ loop {} }`, removes `#[cfg(test)]` items, and drops unreferenced private helpers before emitting `.rmeta`.
- `carnage-svh-driver` overrides `crate_hash` with a deterministic interface `SVH`. The stripped `.rmeta` and full `.rlib` always match with **0 `E0460`** errors.
- `carnage-svh-driver` disables cross-crate stub inlining (`InliningThreshold::Never`) so `{ loop {} }` stubs never inline into downstream crates.
- `carnage` enables [Cranelift](https://cranelift.dev/) on `opt-level=0` (`fastbuild`) when the sysroot includes it. A `< 1 ms` pre-check routes `asm!` and `core::arch::` crates directly to LLVM. Set `CARNAGE_NO_CRANELIFT=1` to disable Cranelift. This setting has 0% impact on `--release`.

### Code Example

1. **Source file (`lib.rs`):**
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

2. **Header that `carnage_header` passes to `rustc --emit=metadata`:**
```rust
pub fn add(a: i32, b: i32) -> i32 { loop {} }
// #[cfg(test)] and unreferenced private fns are stripped -> bit-identical .rmeta SHA-256!
```

3. **Where early cutoff occurs (Bazel vs Cargo):**

**Bazel (automatic via SHA-256 content hashing):**
```text
Edit libA.rs body
  -> Action A1 (carnage_header): emits libA.rmeta (IDENTICAL SHA-256!)
  -> Action B  (downstream crate B): Bazel hashes inputs -> sha256(libA.rmeta) UNCHANGED -> CACHE HIT (SKIPPED!)
  -> Action A2 (Rustc): builds new libA.rlib with your edited body
  -> Final link: links cached libB.rlib + new libA.rlib -> binary runs your new code
```

**Cargo (`carnage daemon` manages cutoff because Cargo tracks file timestamps):**
```text
Edit libA.rs body
  -> carnage check: AST Isolation Gate sees only a concrete body changed
  -> carnage-driver: type-checks + borrow-checks crate A alone in RAM (0 .rmeta writes, target/ untouched)
  -> Downstream crate B: never invoked at all!
```

4. **How the final link succeeds with 0 `E0460`:**
```bash
# Action A1 (.rmeta) and Action A2 (.rlib) both get the exact same interface SVH:
CARNAGE_SVH_HEX=a1b2c3d4e5f60708 carnage-svh-driver ...
```

## Measured Impact (`starlift`, 2.33M LOC, 80-core RBE)

- Remote compiles per body-only batch: **521 -> 6** (**98.8% less compute**, **87x fewer**)
- Batch wall time: **120.3 s -> 28.7 s** (**4.2x faster**, **76% reduction**)
- Test verification: **922 Linux and 377 Windows tests** pass with **0 `E0460`** errors.

## Constraints and Trade-offs

Three limits bound header stripping and early cutoff.

- Linkable early cutoff (`.rmeta` and `.rlib` without `E0460`) requires `carnage-svh-driver`, which needs `rustc-dev` with `RUSTC_BOOTSTRAP=1` or nightly `rustc`. Stable `rustc` without the driver supports metadata-only checks (`--output_groups=metadata`).
- Files that use parent-relative `include_str!("../...")` or `#[path = "../..."]` fail closed to unstripped passthrough.
- Disabling inferred cross-crate inlining (`InliningThreshold::Never`) applies only to dev and test builds. Keep full LLVM inlining enabled for `--release`.

## Upstream Replacement

A `rustc` flag such as `-Z svh-interface-only` would replace this driver. That flag would derive `.rmeta` and `SVH` strictly from public signatures and disable inferred cross-crate inlining of non-`#[inline]` functions in dev builds. See [upstream-wishlist.md](../upstream-wishlist.md).

## Interactions With Other Techniques

- **[`pub` Symbol Pruning](pub-symbol-pruning.md):** Per-consumer pruning extends `.rmeta` header stripping to stop downstream rebuilds when an unused `pub` signature changes.
- **[AST Isolation Gate](ast-isolation-gate.md):** Local checks (`carnage check`) and CI/RBE (`carnage_header`) enforce the same concrete function body stripping rules.
- **[Velocity Ratchet](velocity-ratchet.md):** Removing `.rmeta` leaks (large generic, `#[inline]`, or `async` bodies) directly increases the RBE early-cutoff hit rate.
