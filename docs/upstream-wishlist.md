# Upstream Wishlist: What Would Make `carnage` Obsolete

`carnage` exists because `rustc`, `cargo`, and `rules_rust` still pay crate-wide costs for small, isolated edits. If upstream Rust shipped these 7 capabilities, `carnage` would not be needed:

1. **Interface-only `.rmeta` & SVH (`-Z svh-interface-only` + body stripping):**
   - Emit `.rmeta` and Strict Version Hash (SVH) solely from public signatures, types, and `#[inline]`/`const`/generic bodies, ignoring concrete function bodies and `#[cfg(test)]`.
   - Disable inferred cross-crate inlining of non-`#[inline]` functions in dev/fastbuild so downstream `.rlib`s stay link-compatible with **0 `E0460`** errors.
   - *Replaces:* `carnage_header` and `carnage-svh-driver`.

2. **Persistent `rustc` daemon / query server:**
   - Keep `SessionGlobals`, parsed AST/HIR, and `TyCtxt` resident in RAM across `cargo check` invocations instead of cold-starting `rustc` and writing `.rmeta` to disk on every edit.
   - *Replaces:* `carnage daemon` and `carnage-driver`.

3. **Symbol-level / per-item incremental metadata:**
   - Track downstream crate dependencies at the imported-symbol level (not monolithic crate `.rmeta`), so editing an unused `pub fn` never invalidates unrelated downstream crates.
   - *Replaces:* `daemon-symbol-direct` and `CARNAGE_FILTER_FOR` per-edge `pub` pruning.

4. **Built-in dev hot-patching (Cranelift JIT / `dlopen` trampoline):**
   - Patch edited concrete functions into a warm test or dev process without relinking the full binary.
   - *Replaces:* `carnage test` (`hot_runner.rs`).

5. **Per-`#[test]` body caching (`executed=1 cached=N`):**
   - Hash individual `#[test]` bodies and skip unchanged passing tests when only a test body changes.
   - *Replaces:* `run_test_only` and `compute_changed_test_filter`.

6. **Fast dev defaults out of the box in `cargo`:**
   - Default dev builds to `lld`/`mold`, `rustc_codegen_cranelift` (with LLVM fallback for unsupported `asm!`/SIMD), and fast dev linking without manual `.cargo/config.toml` setup.
   - *Replaces:* `carnage init` scaffolding.

7. **Built-in crate-graph velocity lints in `cargo` / `clippy`:**
   - Warn on monolithic crates, high `pub`-fanout (`pub_items * rdeps`), and `.rmeta` leaks (large generic/`#[inline]`/`async` bodies).
   - *Replaces:* `carnage analyze` and `carnage ratchet`.
