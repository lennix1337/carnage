<h1 align="center">carnage</h1>

<p align="center">
  Inspired by <a href="https://blood-lang.org/">Blood</a>, I wanted to understand how it was so fast, and what could be brought back to Rust proper without losing what makes Rust good. <strong>This project is that exploration.</strong>
</p>

Blood feels instant because it isolates work per definition, while Rust still pays crate-wide costs for small edits. This repo aims to bring those speedups back into Rust without giving up Rust's safety or ecosystem, by measuring each part of that gap.

## Compile & Edit Loop

- **[Warm `check` on a function-body edit](scenarios/warm-check-fn-body/)**
- **[Warm `test` on a function-body edit](scenarios/warm-test-fn-body/)**
- **[Warm `check` on a signature, struct, or trait edit](scenarios/signature-and-trait-edits/)**
- **[Why generics, `const`, `async`, and `impl Trait` leak across crates](scenarios/generics-const-async-rpit/)**
- **[Proc-macro overhead vs in-compiler `@derive`](scenarios/macros-and-derive/)**
- **[Cold builds from a clean target directory](scenarios/cold-builds/)**

## Runtime & Ecosystem

- **[Release runtime (`--release`): SIMD, SoA, and zero-cost parity](scenarios/release-runtime/)**
- **[Why bring Blood's speed into Rust instead of switching](scenarios/maturity-and-ecosystem/)**
