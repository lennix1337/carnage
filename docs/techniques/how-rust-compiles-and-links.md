# Primer: How Rust Compiles, Links, and Relocates Code

This primer defines the compilation and linking terms in the `carnage` technique docs.

## 1. `.rmeta` (The Crate Header)

`rustc` emits `libA.rmeta` when it compiles crate `A`.

- `.rmeta` stores the public interface of crate `A`. This interface includes signatures, structs, traits, and the bodies of generic, `#[inline]`, and `const` functions.
- A downstream crate `B` reads only `libA.rmeta` during type-checking. Crate `B` does not read the compiled machine code of crate `A` at this stage.

## 2. `.o` and `.rlib` (Object Files and Symbols)

LLVM or [Cranelift](https://cranelift.dev/) lowers the functions of crate `A` into machine code inside an object file (`.o`) and archives that file inside `libA.rlib`.

- A **symbol** is a named entry in an `.o` file, such as `_ZN1a3add17h...`. The symbol maps a name to the exact byte offset of the machine code for `a::add`.
- Inside `B.o`, every call to `a::add` stores a **relocation** placeholder. The relocation tells the linker to write the final address of `a::add` later.

## 3. `SVH` (Strict Version Hash)

`rustc` embeds a **`SVH`** hash into both `libA.rmeta` and `libA.rlib`.

- When crate `B` compiles against `libA.rmeta`, `rustc` records the `SVH` of crate `A` inside crate `B`.
- At link time, `rustc` verifies that `libA.rlib` carries the exact same `SVH`. If the hashes differ, `rustc` aborts with error `E0460` ("found possibly newer version of crate").

## 4. The Linker and Relocations (`ld`, `lld`, `mold`)

The **linker** combines `B.o`, `libA.rlib`, and every dependency `.rlib` into one executable binary in two steps.

1. **Symbol resolution:** The linker matches every undefined symbol in `B.o` (such as `a::add`) to its definition in `libA.rlib`.
2. **Relocation:** The linker writes the final memory address over every placeholder call and jump in the machine code.

Static linking copies and relocates hundreds of `.rlib` archives into a 100 MB binary on every 1-line edit. That step often takes 5–30 seconds. Parallel linkers such as [`lld`](https://lld.llvm.org/) and [`mold`](https://github.com/rui314/mold) distribute this work across CPU cores.

## 5. Static Linking vs Dynamic Linking (`dylib` and `dlopen`)

Rust supports static linking by default, dynamic linking via shared libraries, and single-function `dlopen` hot-patching in `carnage test`.

- **Static linking (Rust default):** The linker copies all `.rlib` machine code into the final binary. Static linking suits `--release` builds that require one binary and full LTO or inlining. It slows dev relinking.
- **Dynamic linking (`-C prefer-dynamic`, `.dylib`, `.so`):** The build keeps shared libraries in separate files. The OS loader (`dyld` on macOS, `ld.so` on Linux) resolves symbols and relocations at process startup.
- **`dlopen` hot-patching (`carnage test`):** `carnage` compiles only the 1 edited function into a small `.dylib` and loads it with `dlopen`. It then updates 1 `AtomicUsize` trampoline slot in the running test process. The OS loader resolves relocations with zero relinking (see [jit-hot-patching.md](jit-hot-patching.md)).
