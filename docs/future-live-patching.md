# Future Direction: Live Hot-Patching vs. Dioxus Subsecond

**Status: Future consideration (not scheduled).**
This note records an architecture review comparing `carnage` (`hot_runner.rs`, `cranelift_cache.rs`, and `carnage-driver`) against Dioxus 0.7 Subsecond (`ThinLink` and ASLR jump tables).

## Current State

`carnage` hot-patches scalar concrete function bodies without annotations, while non-scalar edits still relink a patch dylib.

- **Where `carnage` leads:** `carnage` provides automatic atomic jump slots with zero `subsecond::call` annotations (`hot_runner.rs`) and workspace interface hashing (`gate.rs`, `header.rs`). It also provides zero-link scalar Cranelift JIT (`cranelift_cache.rs`), call-graph test scoping (`daemon.rs`), and fail-closed soundness.
- **Where `carnage` trails:** Non-scalar edits (`String`, `Vec`, structs, and crate helpers) rebuild a patch crate into a dylib (~150–400 ms). They do not JIT a single function. `carnage` also does not hot-patch long-lived stateful apps (`carnage run --watch`).
- **Measured bottleneck (Apple M5 Ultra):** On warm scalar tests (`48.02 ms` p50), `rustc` type and borrow checking takes `90%` (`43.18 ms`). Cranelift JIT takes `0.41 ms`, and the atomic pointer swap takes `0.0013 ms`.

## Why Not Copy Subsecond ThinLink

Copying Subsecond `ThinLink` introduces static-identity bugs, call-redirection limits, and a larger trusted computing base (TCB).

- Subsecond encounters duplicate-static bugs (`dioxus#5237`) because ASLR offsets cannot merge duplicate static definitions across loaded modules.
- Object and CGU diffing cannot redirect existing direct call instructions without indirection or unsafe code patching.
- A custom linker wrapper and object loader expand the TCB across Mach-O, ELF, and PE.

## Alternative 3-Wave Blueprint (If Pursued Later)

Three incremental waves can generalize hot-patching without a custom linker.

1. **OS-Relocated Live Symbol Table (`live_symbols.rs`, `< 0.1 ms` bind):**
   Emit a compiler-generated read-only pointer table (`__DATA_CONST,__carnage` on Mach-O, `.data.rel.ro` on ELF) that references live statics and private helper thunks.
   Let the OS dynamic loader apply ASLR on load.
   Verify the image, compiler, ABI, and layout identity before binding.
2. **Checked MIR Directly to Cranelift JIT (`20–40 ms` edit-to-test, zero linking):**
   Extend `crates/carnage-driver/src/main.rs` to export checked MIR for the single edited concrete function body.
   Lower that checked MIR directly into Cranelift against the live symbol table.
   This step removes `ld`, `ThinLink`, and `dlopen` while reusing resident compiler checks.
   Fail closed on TLS, unwind frames, unknown imports, and unsupported checked arithmetic.
   Enforce W^X (`MAP_JIT`, `pthread_jit_write_protect_np`, and `sys_icache_invalidate` on Apple Silicon).
3. **Stateful `carnage run --watch` (`< 1 ms` publication):**
   Apply the patch inside the child process between requests or UI frames.
   Publish one immutable generation with Release/Acquire atomics.
   Restart the process on any layout, signature, or memory-budget uncertainty.

## Impact, Cost, and the Catch

Full MIR-to-JIT patching reduces non-scalar test latency, but it adds nightly maintenance cost and unsafe platform code.

- **Impact:** Non-scalar edit-to-test latency decreases from `~150–400 ms` to `~25–45 ms`. Workspaces also gain live app reloading without app-level macros.
- **Cost:** Implementation requires `~1,500–2,500` LOC plus an unsafe JIT and platform surface.
- **The Catch:**
  1. **Nightly `rustc_private` MIR churn:** Every nightly upgrade can break MIR-to-Cranelift lowering in `carnage-driver`.
  2. **Hard Rust limits remain:** Generic, `#[inline]`, `const`, layout-changing, and TLS edits still fail closed to a full rebuild or restart.
  3. **OS security friction:** Apple Silicon W^X and hardened runtime entitlements add platform-specific failure modes.
  4. **Lower-cost alternative:** Combining resident `carnage-driver` checking with `-Zcodegen-backend=cranelift` captures most inner-loop gains with a much smaller TCB.
