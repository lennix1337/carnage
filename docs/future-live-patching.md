# Future Direction: Live Hot-Patching vs. Dioxus Subsecond

Status: **Future consideration (not scheduled).** Captured after an architecture review comparing `carnage` (`hot_runner.rs` + `cranelift_cache.rs` + `carnage-driver`) against Dioxus 0.7's Subsecond (`ThinLink` + ASLR jump tables).

## Current State

- **Where `carnage` already wins:** Automatic atomic jump slots with zero `subsecond::call` annotations (`hot_runner.rs`), multi-crate workspace interface hashing (`gate.rs`, `header.rs`), zero-link scalar Cranelift JIT (`cranelift_cache.rs`), call-graph test scoping (`daemon.rs`), and fail-closed soundness.
- **Where `carnage` is behind:** Non-scalar edits (`String`, `Vec`, structs, crate helpers) rebuild a patch crate into a dylib (~150–400 ms) instead of JITing a single function, and `carnage` does not hot-patch long-lived stateful apps (`carnage run --watch`).
- **Measured bottleneck (Apple M5 Ultra):** On warm scalar tests (`48.02 ms` p50), `90%` (`43.18 ms`) is `rustc` type/borrow checking, `0.41 ms` is Cranelift JIT, and `0.0013 ms` is the atomic pointer swap.

## Why Not Copy Subsecond's ThinLink

- Subsecond hits duplicate-static bugs (`dioxus#5237`) because ASLR offsets cannot merge duplicate static definitions across loaded modules.
- Object/CGU diffing cannot redirect existing direct call instructions without indirection or unsafe code patching.
- Adding a custom linker wrapper and object loader expands the TCB significantly across Mach-O, ELF, and PE.

## Alternative 3-Wave Blueprint (If Pursued Later)

1. **OS-Relocated Live Symbol Table (`live_symbols.rs`, `< 0.1 ms` bind):**
   - Emit a compiler-generated read-only pointer table (`__DATA_CONST,__carnage` on Mach-O, `.data.rel.ro` on ELF) pointing to live statics and private helper thunks.
   - Let the OS dynamic loader apply ASLR automatically. Verify image, compiler, ABI, and layout identity before binding.
2. **Checked MIR Directly to Cranelift JIT (`20–40 ms` edit-to-test, zero linking):**
   - Extend `crates/carnage-driver/src/main.rs` to export already-checked MIR for the single edited function.
   - Lower checked MIR directly into Cranelift against the live symbol table, eliminating `ld`/`ThinLink`/`dlopen` and reusing resident compiler checking in one step.
   - Fail closed on TLS, unwind frames, unknown imports, and unsupported checked arithmetic. Enforce W^X (`MAP_JIT`, `pthread_jit_write_protect_np`, `sys_icache_invalidate` on Apple Silicon).
3. **Stateful `carnage run --watch` (`< 1 ms` publication):**
   - Patch inside the child process, pause between requests or UI frames, and publish one immutable generation via Release/Acquire atomics.
   - Restart cleanly on any layout, signature, or memory-budget uncertainty.

## Impact, Cost, and the Catch

- **Impact:** Drops non-scalar edit-to-test latency from `~150–400 ms` to `~25–45 ms` and enables live workspace-wide app reloading without app-level macros.
- **Cost:** ~1,500–2,500 LOC plus unsafe JIT/platform surface.
- **The Catch:**
  1. **Nightly `rustc_private` MIR churn:** Every nightly upgrade can break MIR-to-Cranelift lowering in `carnage-driver`.
  2. **Hard Rust limits remain:** Generic, `#[inline]`, `const`, layout-changing, and TLS edits still fail closed to a full rebuild or restart.
  3. **OS security friction:** Apple Silicon W^X and hardened runtime entitlements add platform-specific failure modes.
  4. **Lower-cost alternative:** Reusing resident `carnage-driver` checking plus `-Zcodegen-backend=cranelift` captures most of the inner-loop gain with a much smaller TCB.
