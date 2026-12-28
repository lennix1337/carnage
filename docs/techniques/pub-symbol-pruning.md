# Per-Consumer `pub` Pruning & `pub`-Fanout

## The Words
- **`rdeps` (Reverse dependencies):** Downstream crates that depend on a shared library crate.
- **`pub`-fanout:** `pub_items * rdeps`, the blast radius of a public signature edit.
- **Consumer pruning:** Dropping `pub` items from a library header that a specific downstream crate never imports.

## The Mental Model
A fat shared crate forces every downstream crate to rebuild when any `pub` item changes. Prune each library header down to only the symbols each consumer actually imports.

## How `carnage` Does It
- `extract_consumer_used_symbols` scans a consumer's AST (via [`syn`](https://docs.rs/syn)) for `dep::` and `use dep::...` symbols, failing closed on glob imports (`use dep::*;`).
- `prune_pub_items_for_consumer` drops unused `pub` items while keeping transitive type dependencies and `impl` blocks for kept types.
- `compute_pinned_crate_svh_hex` pins SVH to `(crate_name, target, edition, cfg)` so pruned `.rmeta` and full `.rlib` link with **0 `E0460`**.

### Literally How It Works (Code Example)

1. **Fat shared crate (`win32_core/src/lib.rs`):**
```rust
pub struct Handle(pub u32);
pub fn check_handle(h: Handle) -> bool { h.0 != 0 }
pub fn audio_mix(buf: &mut [f32]) { /* edit signature here! */ }
```

2. **Consumer crate (`vfs/src/lib.rs`):**
```rust
use win32_core::{Handle, check_handle}; // never imports `audio_mix`
pub fn is_open(h: Handle) -> bool { check_handle(h) }
```

3. **Pruned header `carnage_header` emits for `vfs` (`CARNAGE_FILTER_FOR=vfs/src/lib.rs`):**
```rust
pub struct Handle(pub u32);
pub fn check_handle(h: Handle) -> bool { loop {} }
// `audio_mix` is pruned -> changing `audio_mix`'s signature does NOT rebuild `vfs`!
```

## Measured Impact
- `starlift-win32-core` (`1,389` `pub` items, `28` `rdeps`): **28/28 consumers prunable** (`0` glob bailouts), **98.7% of `pub` items prunable** per consumer (avg `17.9 / 1,389` imported).
- Internal Rust workspace (`daemon-symbol-direct`): editing an unused `pub fn` skips **16/17 crates** (`403 ms`).

## What's the Catch?
- Consumers that use glob imports (`use dep::*;`) fail closed to the full unpruned `.rmeta`.
- In Bazel, per-edge pruning creates one small header action per `(fat_crate, consumer)` pair, so it should only be enabled on high-fan-out shared crates (`rdeps >= 5`).
- Pinned crate-identity SVH relies on the build system guaranteeing `.rmeta` and `.rlib` come from the same commit.

## What Would Replace This Upstream
Symbol-level incremental metadata in `rustc` and `cargo` / `rules_rust` so downstream crates only invalidate when an imported `pub` item changes, not when any item in the crate changes. See [upstream-wishlist.md](../upstream-wishlist.md).

## Interactions With Other Techniques
- **[`.rmeta` Early Cutoff](rmeta-early-cutoff.md):** Runs after concrete-body stripping and uses pinned SVH in `carnage-svh-driver` so pruned `.rmeta` and full `.rlib` link with **0 `E0460`**.
- **[Velocity Ratchet](velocity-ratchet.md):** `carnage analyze` ranks `pub_items * rdeps` to pinpoint the exact fat shared crates where per-edge pruning or crate splitting pays off most.
