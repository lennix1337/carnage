<h1 align="center">carnage</h1>

<p align="center">
  Inspired by <a href="https://blood-lang.org/">Blood</a>, I wanted to understand how it was so fast, and what could be brought back to Rust proper without losing what makes Rust good. <strong>This project is that exploration.</strong>
</p>

---

## Why Blood Feels Instant (and Rust Does Not)

Blood caches work at the definition level, so small edits only check and test what actually changed. Cargo and `rustc` still repeat workspace, crate, and metadata work around the real typecheck and borrowcheck.

- **[Warm `check` on a function-body edit](scenarios/warm-check-fn-body/)**
- **[Warm `test` on a function-body edit](scenarios/warm-test-fn-body/)**
- **[Warm `check` on a signature, struct, or trait edit](scenarios/signature-and-trait-edits/)**
- **[Warm `check` on generics, `const`, `async`, and `impl Trait`](scenarios/generics-const-async-rpit/)**
- **[Warm `check` on macros and `@derive`](scenarios/macros-and-derive/)**
- **[Cold `check` and `test` from a clean target directory](scenarios/cold-builds/)**
- **[Release runtime (`--release`) throughput and latency](scenarios/release-runtime/)**
- **[Ecosystem maturity, safety, and tooling parity](scenarios/maturity-and-ecosystem/)**
