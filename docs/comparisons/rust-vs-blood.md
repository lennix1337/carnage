# Rust vs Blood: Full Use-Case Map

Blood (`blood 0.0.24`) checks single definitions in 23–30 ms, whereas standard Rust (`cargo` + `rustc`) re-checks whole crates in 128–1,196 ms.
Standard Rust pairs that cost with a mature ecosystem and borrow checker.

This exploration starts with **warm concrete function body edits** (row 1).
The table below tracks all eight build and edit scenarios between Blood (`blood 0.0.24`) and Rust (`cargo` + `rustc`).

| Use-Case | Blood (`blood 0.0.24`) | Rust (`cargo` + `rustc`) |
|---|---|---|
| **Warm concrete function body edit** *(private or non-opaque `pub fn`)* | Re-checks one definition (**23–30 ms**) and runs only reachable tests (**192–222 ms**). | Re-parses the whole crate, re-encodes `.rmeta`, and cascades downstream crates (**128–1,196 ms** check, **981–1,321 ms** test). |
| **Signature, struct, or trait edit** | Invalidates at **definition** granularity (only callers of that item). | Invalidates at **crate** granularity (every downstream crate depending on the edited crate). |
| **Generics, `const`, `async`, RPIT** | Explicit boundary types and effect clauses keep inference local. | Monomorphization, CTFE, and `impl Trait` leak bodies into `.rmeta` across crates. |
| **Macros and `@derive`** | Runs `@derive` Blood functions directly inside the compiler. | Compiles proc-macro crates separately and re-expands tokens on every build. |
| **Test-only edits** | Caches passing tests (`executed=1 cached=N`). | Re-compiles and re-links the entire crate test binary before running one test. |
| **Cold builds** | Ties on small zero-dep code (**815–839 ms** cold `test`) with a batteries-included `std`. | Ties on small zero-dep code (**813 ms** cold `test`) and slows on large crates.io graphs. |
| **Release runtime (`--release`)** | Emits native code with no GC (**0.59 ms** 50 MB SIMD scan, **0.70 ms** 1M SoA pack). | Emits native LLVM code with no GC (**0.53 ms** 50 MB SIMD scan, **0.93 ms** 1M SoA pack). |
| **Maturity and ecosystem** | Early pre-alpha with unaudited crypto/TLS and no stability guarantee before 1.0. | Mature borrow checker, audited crypto/TLS, crates.io, and stable tooling. |
