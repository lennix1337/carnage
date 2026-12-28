# `.rmeta` Header Stripping & SVH Early Cutoff

## The Words
- **`.rmeta`:** The metadata file `rustc` emits so downstream crates can type-check against a library.
- **SVH (Strict Version Hash):** A hash `rustc` embeds in `.rmeta` and `.rlib` to ensure they match at link time.
- **Early cutoff:** Stopping a rebuild chain as soon as an upstream output hash stays identical.

## The Mental Model
Give downstream crates a header that contains only signatures, not function bodies. When a body changes, the header stays bit-identical and downstream crates hit cache.

## How `carnage` Does It
- `carnage_header` strips concrete function bodies to `{ loop {} }`, removes `#[cfg(test)]` items, and drops unreferenced private helpers before emitting `.rmeta`.
- `carnage-svh-driver` overrides `crate_hash` with a deterministic interface SVH so stripped `.rmeta` and full `.rlib` always match (**0 `E0460`** errors).
- Disables cross-crate stub inlining (`InliningThreshold::Never`) so `{ loop {} }` stubs can never inline into downstream crates.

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
