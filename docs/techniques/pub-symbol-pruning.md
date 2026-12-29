# Per-Consumer `pub` Pruning & `pub`-Fanout

`carnage_header` prunes each shared library header to the `pub` items that a specific downstream crate imports.

## Terms

- **`rdeps` (Reverse dependencies):** Downstream crates that depend on a shared library crate.
- **`pub`-fanout:** The product `pub_items * rdeps`, which measures the rebuild blast radius of a public signature edit.
- **Consumer pruning:** Removing `pub` items from a library header that a specific downstream crate never imports.

## Core Rule

A large shared crate forces every downstream crate to rebuild when any `pub` item changes. Prune each library header to only the symbols that each downstream crate imports.

## How `carnage` Prunes Shared Headers

`carnage` computes per-consumer imports at the AST level and pins the crate `SVH`.

- `extract_consumer_used_symbols` scans the AST of a downstream crate with [`syn`](https://docs.rs/syn) for `dep::` and `use dep::...` paths. It fails closed on glob imports (`use dep::*;`).
- `prune_pub_items_for_consumer` drops unused `pub` items from the header. It retains transitive type dependencies and `impl` blocks for retained types.
- `compute_pinned_crate_svh_hex` pins the `SVH` to `(crate_name, target, edition, cfg)`. The pruned `.rmeta` and full `.rlib` then link with **0 `E0460`** errors.

### Code Example

1. **Shared crate (`win32_core/src/lib.rs`):**
```rust
pub struct Handle(pub u32);
pub fn check_handle(h: Handle) -> bool { h.0 != 0 }
pub fn audio_mix(buf: &mut [f32]) { /* edit signature here! */ }
```

2. **Downstream crate (`vfs/src/lib.rs`):**
```rust
use win32_core::{Handle, check_handle}; // never imports `audio_mix`
pub fn is_open(h: Handle) -> bool { check_handle(h) }
```

3. **Pruned header that `carnage_header` emits for `vfs` (`CARNAGE_FILTER_FOR=vfs/src/lib.rs`):**
```rust
pub struct Handle(pub u32);
pub fn check_handle(h: Handle) -> bool { loop {} }
// `audio_mix` is pruned -> changing `audio_mix`'s signature does NOT rebuild `vfs`!
```

## Measured Impact

- `starlift-win32-core` (`1,389` `pub` items, `28` `rdeps`): **28/28 downstream crates prunable** (`0` glob bailouts). Each downstream crate prunes **98.7%** of `pub` items (avg `17.9 / 1,389` imported).
- Internal Rust workspace (`daemon-symbol-direct`): editing an unused `pub fn` skips **16/17 crates** (`403 ms`).

## Constraints and Trade-offs

Three limits bound per-consumer pruning.

- Downstream crates that use glob imports (`use dep::*;`) fail closed to the full unpruned `.rmeta`.
- In Bazel, per-edge pruning creates one small header action per `(shared_crate, consumer)` pair. Enable it only on high-fan-out shared crates (`rdeps >= 5`).
- A pinned crate-identity `SVH` requires the build system to guarantee that `.rmeta` and `.rlib` originate from the same commit.

## Upstream Replacement

Symbol-level incremental metadata in `rustc`, `cargo`, and `rules_rust` would replace per-consumer header pruning. Downstream crates would then rebuild only when an imported `pub` item changes. See [upstream-wishlist.md](../upstream-wishlist.md).

## Interactions With Other Techniques

- **[`.rmeta` Early Cutoff](rmeta-early-cutoff.md):** Consumer pruning runs after concrete function body stripping. It uses a pinned `SVH` in `carnage-svh-driver` so pruned `.rmeta` and full `.rlib` link with **0 `E0460`** errors.
- **[Velocity Ratchet](velocity-ratchet.md):** `carnage analyze` ranks `pub_items * rdeps` to identify the shared crates where per-edge pruning or crate splitting yields the largest reduction.
