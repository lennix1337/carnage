<h1 align="center">carnage</h1>

<p align="center">
  Inspired by <a href="https://blood-lang.org/">Blood</a>, I wanted to understand how it was so fast, and what could be brought back to Rust proper without losing what makes Rust good. <strong>This project is that exploration.</strong>
</p>

---

## Why Blood Feels Instant (and Rust Does Not)

Blood caches work at the definition level, so small edits only check and test what actually changed. Cargo and `rustc` still repeat workspace, crate, and metadata work around the real typecheck and borrowcheck.

## Scenarios

1. **[Warm `check` on a function-body edit](scenarios/warm-check-fn-body/)**  
   15.4 ms check, 48.0 ms test. Full waste breakdown and benchmarks on `ripgrep`, `clap`, `ratatui`, and `tokio`.

*Next up: signature edits, multi-file refactors, cold builds, full test suites, and runtime parity ([full map](docs/rust-vs-blood.md)).*
