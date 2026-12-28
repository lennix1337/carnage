# Upstream Wishlist: What Would Make `carnage` Obsolete

`carnage` exists because `rustc`, `cargo`, and `rules_rust` still pay crate-wide costs for small, isolated edits. If upstream Rust shipped these capabilities, `carnage` would not be needed:

1. **Interface-only `.rmeta` & SVH (`-Z svh-interface-only` + body stripping):**
   - Derive `.rmeta` and SVH strictly from public signatures, ignoring concrete function bodies and `#[cfg(test)]`, and disable inferred cross-crate inlining of non-`#[inline]` functions in dev builds.
   - *Replaces:* [`.rmeta` Early Cutoff](techniques/rmeta-early-cutoff.md#what-would-replace-this-upstream) (`carnage_header` + `carnage-svh-driver`).

2. **Persistent `rustc` daemon / query server:**
   - Keep `SessionGlobals`, parsed AST/HIR, and `TyCtxt` resident in RAM across `cargo check` invocations without writing `.rmeta` to disk.
   - *Replaces:* [AST Isolation Gate](techniques/ast-isolation-gate.md#what-would-replace-this-upstream) (`carnage daemon` + `carnage-driver`).

3. **Symbol-level / per-item incremental metadata:**
   - Track downstream dependencies at the imported-symbol level so editing an unused `pub fn` never invalidates unrelated downstream crates.
   - *Replaces:* [`pub` Symbol Pruning](techniques/pub-symbol-pruning.md#what-would-replace-this-upstream) (`daemon-symbol-direct` + `CARNAGE_FILTER_FOR`).

4. **Built-in dev hot-patching & per-`#[test]` body caching:**
   - Patch edited concrete functions into a warm test or dev process without relinking, and skip unchanged passing `#[test]` functions.
   - *Replaces:* [JIT Hot-Patching](techniques/jit-hot-patching.md#what-would-replace-this-upstream) (`carnage test` + `compute_changed_test_filter`).

5. **Fast dev defaults & crate-graph velocity lints in `cargo` / `clippy`:**
   - Default dev builds to `lld`/`mold` and `rustc_codegen_cranelift` (with LLVM fallback), and warn on monolithic crates, high `pub`-fanout (`pub_items * rdeps`), and `.rmeta` leaks.
   - *Replaces:* [Velocity Ratchet](techniques/velocity-ratchet.md#what-would-replace-this-upstream) (`carnage init`, `carnage analyze`, `carnage ratchet`).
