# AGENTS.md — `carnage`

Instructions for coding agents installing `carnage`, writing new Rust code, or refactoring an existing Rust workspace for fast iteration velocity.

## 1. Install

```bash
cargo install --path crates/carnage
carnage doctor
```

Or install directly from GitHub:

```bash
cargo install --git https://github.com/stefanpenner/carnage
```

Optional: enable the 12–15 ms resident nightly `carnage-driver` fast path:

```bash
rustup toolchain install nightly --profile minimal --component rustc-dev
cargo +nightly install --path crates/carnage-driver
```

## 2. Run on Any Cargo Workspace

```bash
carnage daemon -w /path/to/workspace &   # start resident worker
carnage check  -w /path/to/workspace     # warm function-body check
carnage test   -w /path/to/workspace     # Cranelift hot-patched, scoped tests
carnage status -w /path/to/workspace     # inspect cache hits and driver status
carnage stop   -w /path/to/workspace     # stop resident worker
```

## 3. Verify & Benchmark This Repo

```bash
cargo test --workspace                                      # 38 unit tests
cargo run --release --bin bench -- all                      # warm check + test + fault injection
cargo bench -p blood-examples --bench release_runtime       # SIMD + SoA divan benchmarks
cargo bench -p blood-examples --bench deterministic_testing # deterministic test divan benchmarks
```

## 4. Coding Standards for New Rust Code

When writing new Rust code, follow these rules so builds stay fast and tests stay deterministic:

- **Keep hot logic in private concrete functions:** Put implementation logic in private, non-generic, non-`#[inline]`, non-`const`, non-`async`, non-`impl Trait` helpers so edits hit `carnage`'s 12–15 ms fast path and never leak MIR into `.rmeta`.
- **Keep generic / `async` / `pub` wrappers thin:** Delegate from `pub fn`, `fn<T>`, and `async fn` into concrete private inner functions (`compute_score` -> `compute_score_inner`).
- **Enforce sans-IO:** Pass filesystem, network, and clock access behind narrow traits (`Fs`, `Clock`, `Net`). Ban `std::fs::File`, `std::net::TcpStream`, and `std::time::SystemTime` in core crates via `clippy.toml` (`disallowed-types`) or `#![no_std]`.
- **Prefer `macro_rules!` over proc-macros:** Avoid adding `syn`/`quote`/`proc-macro2` compile weight for simple derives or SoA layouts.
- **Use hardware-floor primitives:** Use `memchr` for byte scans, pre-allocated private-column SoA (`soa_derive` or `with_capacity`), and `deranged`/`nutype` for ranged/refined value types.
- **Write deterministic tests:** Use `proptest` (with committed `proptest-regressions/`), `stateright` for state-machine invariants, and `turmoil`/`loom` for concurrency instead of wall-clock sleeps.

## 5. Refactoring Existing Workspaces for Velocity

When asked to speed up an existing Rust repo with `carnage`:

1. Start `carnage daemon -w <ws> &` and run `carnage status -w <ws>` to see how many functions are currently isolated vs falling back.
2. Extract bodies of frequently edited `pub fn`, `#[inline]`, generic, or `async` functions into private concrete helper functions so edits stop cascading `.rmeta` rebuilds.
3. Add a `clippy.toml` with `disallowed-types` in core crates to isolate I/O behind traits and replace slow integration tests with deterministic unit tests.
4. Use `carnage check` and `carnage test` during inner-loop edits; run full `cargo test --workspace` before committing.

## 6. Safety Invariants

- `carnage check` writes only to `.brs/scratch/` and never modifies Cargo's `target/`.
- Any edit to signatures, `pub` items, generics, `const fn`, `async fn`, `#[inline]`, `impl Trait`, macros, `static`/`const`, or syntax fails closed to full `cargo`.
- See `docs/soundness.md` for the full fail-closed contract.
