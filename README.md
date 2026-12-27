<h1 align="center">carnage</h1>

<p align="center">
  Inspired by <a href="https://blood-lang.org/">Blood</a>, I wanted to understand how it was so fast, and what could be brought back to Rust proper without losing what makes Rust good. <strong>This project is that exploration.</strong>
</p>

---

## Why Blood Feels Instant (and Rust Does Not)

On a **warm `check`** where you change one line inside a function body (`fn` body edit), its signature, callers, and downstream crates do not change. Blood's `query-v2` engine checks only that definition (**22.96 ms** private, **30.05 ms** `pub fn`), and its test runner executes only reachable tests (**202–222 ms**, `executed=8 cached=3`).

Spoiler: Cargo does none of that.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/blood-vs-rust-dark.svg">
    <source media="(prefers-color-scheme: light)" srcset="docs/blood-vs-rust-light.svg">
    <img alt="1-line body change, from Blood's own examples: carnage takes 15.4 ms, Blood 0.0.24 takes 28.5 ms, and Rust 1.101.0 cargo check takes 127.8 ms" src="docs/blood-vs-rust-light.svg" width="1060">
  </picture>
</p>

[Runnable examples](examples/) · [Rust benchmark](examples/src/bin/bench.rs)

---

## Scenarios

- **[Warm `check` for a function-body-only edit](scenarios/warm-check-fn-body/)** — Cuts warm checks to **15.4 ms** (**1.86x** faster than Blood, **8.3x** faster than Cargo) and warm tests to **48.0 ms** (**4.2x** faster than Blood, **27.5x** faster than Cargo), with per-project benchmarks on `ripgrep`, `clap`, `ratatui`, and `tokio`.
- *More scenarios coming next (signature edits, multi-file refactors, cold builds, full test suites, and runtime parity). See the [full Rust vs Blood use-case map](docs/rust-vs-blood.md).*
