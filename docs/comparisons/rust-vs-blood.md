# Rust vs Blood: Full Use-Case Map

This exploration starts with **warm `fn` body edits** (row 1). The table below tracks the full set of build and edit scenarios between Blood (`blood 0.0.24`) and Rust (`cargo` + `rustc`) that we will work through over time.

| Use-Case | Blood (`blood 0.0.24`) | Rust (`cargo` + `rustc`) |
|---|---|---|
| **Warm `fn` body edit** *(private or non-opaque `pub fn`)* | Re-checks one definition (**23–30 ms**), runs only reachable tests (**192–222 ms**). | Re-parses the whole crate, re-encodes `.rmeta`, cascades downstream crates (**128–1,196 ms** check, **981–1,321 ms** test). |
| **Signature, struct, or trait edit** | Invalidates at **definition** granularity (only callers of that item). | Invalidates at **crate** granularity (every crate depending on the edited crate). |
| **Generics, `const`, `async`, RPIT** | Explicit boundary types and effect clauses keep inference local. | Monomorphization, CTFE, and `impl Trait` leak bodies into `.rmeta` across crates. |
| **Macros and `@derive`** | Runs `@derive` Blood functions directly inside the compiler. | Compiles proc-macro crates separately and re-expands tokens on every build. |
| **Test-only edits** | Caches passing tests (`executed=1 cached=N`). | Re-compiles and re-links the entire crate's test binary before running one test. |
| **Cold builds** | Tied on small zero-dep code (**815–839 ms** cold `test`); batteries-included `std`. | Tied on small zero-dep code (**813 ms** cold `test`); slows down with large crates.io graphs. |
| **Release runtime (`--release`)** | Native code, no GC (**0.59 ms** 50 MB SIMD scan, **0.70 ms** 1M SoA pack). | Native LLVM code, no GC (**0.53 ms** 50 MB SIMD scan, **0.93 ms** 1M SoA pack). |
| **Maturity & ecosystem** | Early pre-alpha, unaudited crypto/TLS, no stability guarantee before 1.0. | Battle-tested borrow checker, audited crypto/TLS, crates.io, stable ABI/tooling. |
