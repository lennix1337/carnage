# AGENTS.md — `carnage`

Quick instructions for coding agents installing or running `carnage` on a Rust workspace.

## 1. Install

```bash
./scripts/install.sh
carnage doctor
```

Optional: enable the 12–15 ms resident nightly `brs-driver` fast path:

```bash
rustup toolchain install nightly --profile minimal --component rustc-dev
./scripts/install.sh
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
cargo test --workspace                          # 38 unit tests
cargo run --release --bin bench -- all          # warm check + test + fault injection
cargo bench -p blood-examples                   # divan release runtime benchmarks
```

## 4. Safety Invariants

- `carnage check` writes only to `.brs/scratch/` and never modifies Cargo's `target/`.
- Any edit to signatures, `pub` items, generics, `const fn`, `async fn`, `#[inline]`, `impl Trait`, macros, `static`/`const`, or syntax fails closed to full `cargo`.
- See `docs/soundness.md` for the full fail-closed contract.
