# Primer: How Rust Compiles, Links, and Relocates Code

A 2-minute guide to the words used across `carnage`'s technique docs.

## 1. `.rmeta` (The Crate Header)
When `rustc` compiles crate `A`, it emits `libA.rmeta`.
- Think of `.rmeta` as `A`'s **public interface** (signatures, structs, traits, and bodies of generic/`#[inline]`/`const` functions).
- Downstream crate `B` only needs `libA.rmeta` to type-check. It does **not** need `A`'s compiled machine code yet.

## 2. `.o` and `.rlib` (Object Files & Symbols)
Next, LLVM or [Cranelift](https://cranelift.dev/) turns `A`'s functions into machine code inside an **object file (`.o`)**, packed into `libA.rlib`.
- A **symbol** is a named entry in that `.o` file (for example, `_ZN1a3add17h...`), pointing to the exact byte offset of `a::add`'s machine code.
- Inside `B.o`, any call to `a::add` is left as a placeholder (**relocation**): *"fill in the real address of `a::add` later."*

## 3. SVH (Strict Version Hash)
`rustc` stamps a hash called the **SVH** into both `libA.rmeta` and `libA.rlib`.
- When `B` compiles against `libA.rmeta`, `B` records `A`'s SVH.
- At link time, `rustc` checks that `libA.rlib` has the **exact same SVH**. If not, it aborts with `E0460` (*"found possibly newer version of crate"*).

## 4. The Linker & Relocations (`ld`, `lld`, `mold`)
The **linker** combines `B.o`, `libA.rlib`, and every dependency `.rlib` into one executable binary:
1. **Symbol resolution:** Matches every undefined symbol in `B.o` (`a::add`) to its definition in `libA.rlib`.
2. **Relocation:** Patches every placeholder call/jump address in the machine code with the final memory address.
- **Why static linking is slow:** Copying and relocating hundreds of `.rlib`s into a 100 MB binary on every 1-line edit takes 5–30 seconds. Fast linkers like [`lld`](https://lld.llvm.org/) and [`mold`](https://github.com/rui314/mold) parallelize this work.

## 5. Static Linking vs Dynamic Linking (`dylib` / `dlopen`)
- **Static linking (Rust default):** Copies all `.rlib` machine code directly into the final binary. Best for `--release` (single binary, full LTO/inlining), slow for dev relinking.
- **Dynamic linking (`-C prefer-dynamic` / `.dylib` / `.so`):** Leaves shared libraries in separate files. The OS loader (`dyld` on macOS, `ld.so` on Linux) resolves symbols and relocations at startup.
- **`dlopen` hot-patching (`carnage test`):** Compiles **only** the 1 edited function into a tiny `.dylib`, loads it into the running test process with `dlopen`, and swaps 1 `AtomicPtr` slot — letting the OS loader handle relocations with **zero relinking** (see [jit-hot-patching.md](jit-hot-patching.md)).
