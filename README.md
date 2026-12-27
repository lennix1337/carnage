<h1 align="center">carnage</h1>

<p align="center">
  Inspired by <a href="https://blood-lang.org/">Blood</a>, I wanted to understand how it was so fast, and what could be brought back to Rust proper without losing what makes Rust good. <strong>This project is that exploration.</strong>
</p>

Blood feels instant because it isolates work per definition, while Rust still pays crate-wide costs for small edits. This repo aims to bring those speedups back into Rust without giving up Rust's safety or ecosystem, by measuring each part of that gap.

## Compile & Edit Loop

| Scenario | Rust 1.101.0 | Blood 0.0.24 | `carnage` |
|---|---:|---:|---:|
| **[Warm `check` on a function-body edit](scenarios/warm-check-fn-body/)** | 127.8 ms | 28.5 ms | **15.4 ms** |
| **[Warm `test` on a function-body edit](scenarios/warm-test-fn-body/)** | 1,321.1 ms | 202.1 ms | **48.0 ms** |
| **[Warm `check` on a signature, struct, or trait edit](scenarios/signature-and-trait-edits/)** | 222.7 ms | def-only | 242.6 ms *(fallback)* |
| **[Why generics, `const`, `async`, and `impl Trait` leak across crates](scenarios/generics-const-async-rpit/)** | up to 44.6x `.rmeta` | local | fallback |
| **[Proc-macro overhead vs in-compiler `@derive`](scenarios/macros-and-derive/)** | 121–127 ms | 24–42 ms | **11–13 ms** |
| **[Cold builds from a clean target directory](scenarios/cold-builds/)** | 813 ms | 815–839 ms | 813 ms |

## Runtime & Ecosystem

- **[Release runtime (`--release`): SIMD, SoA, and zero-cost parity](scenarios/release-runtime/)**
- **[Why bring Blood's speed into Rust instead of switching](scenarios/maturity-and-ecosystem/)**
