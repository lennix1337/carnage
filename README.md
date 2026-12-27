<h1 align="center">carnage</h1>

<p align="center">
  Inspired by <a href="https://blood-lang.org/">Blood</a>, I wanted to understand how it was so fast, and what could be brought back to Rust proper without losing what makes Rust good. <strong>This project is that exploration.</strong>
</p>

---

Blood feels instant because it isolates work per definition, while Rust still pays crate-wide costs for small edits. This repo measures each part of that gap and brings those speedups back into Rust without giving up Rust's safety or ecosystem.

### Compile & Edit Loop

- **[Warm `check` on a function-body edit](scenarios/warm-check-fn-body/)**
- **[Warm `test` on a function-body edit](scenarios/warm-test-fn-body/)**
- **[Warm `check` on a signature, struct, or trait edit](scenarios/signature-and-trait-edits/)**
- **[Warm `check` on generics, `const`, `async`, and `impl Trait`](scenarios/generics-const-async-rpit/)**
- **[Warm `check` on macros and `@derive`](scenarios/macros-and-derive/)**
- **[Cold `check` and `test` from a clean target directory](scenarios/cold-builds/)**

### Runtime & Ecosystem

- **[Release runtime (`--release`) throughput and latency](scenarios/release-runtime/)**
- **[Ecosystem maturity, safety, and tooling parity](scenarios/maturity-and-ecosystem/)**
