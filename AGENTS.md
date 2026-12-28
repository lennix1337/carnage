# AGENTS.md — `carnage`

## Install
```bash
cargo install --git https://github.com/stefanpenner/carnage carnage
# optional 12-15 ms nightly driver:
rustup toolchain install nightly --profile minimal --component rustc-dev
SYSROOT="$(rustc +nightly --print sysroot)"
RUSTFLAGS="-L $SYSROOT/lib -C link-arg=-Wl,-rpath,$SYSROOT/lib" \
  cargo +nightly install --path crates/carnage-driver
```

## Inner Loop (3 Commands)
```bash
carnage check   -w <ws>          # fast concrete-body check (never touches target/ on hit)
carnage test    -w <ws>          # hot-patched, scoped tests (auto-starts daemon)
carnage ratchet -w <ws> [--init] [--check] # rank hotspots + lock/tighten .carnage/ratchet.txt in CI
```

## Verify This Repo
```bash
cargo test --workspace                                      # unit + nemesis + TLA+ + header tests
bazel test //crates/carnage:carnage_header_test             # hermetic Bazel Turbine tests
cargo run --release --bin bench -- all                      # check + test + fault injection
cargo run --release --bin oss_bench -- all 3                # OSS matrix (ripgrep, clap, ratatui, tokio)
cargo bench -p blood-examples --bench release_runtime       # SIMD + SoA divan benches
cargo bench -p blood-examples --bench deterministic_testing # test-VM parity divan benches
```
When improving `carnage`, rerun `bench` and `oss_bench` and update `README.md` + `docs/benchmarks.md` with the new measured numbers.

## Coding Rules (New Rust Code)
- **Concrete bodies:** Put hot logic in concrete non-generic, non-`#[inline]`, non-`const`, non-`async`, non-RPIT functions (`pub fn` or private). Keep generic/`async`/`#[inline]` wrappers thin (`foo` -> `foo_inner`).
- **Sans-IO:** Pass I/O and time via narrow traits (`Fs`, `Clock`, `Net`). Enforce in core crates with `clippy.toml` (`disallowed-types`) or `#![no_std]`.
- **Zero proc-macro bloat:** Prefer `macro_rules!` over `syn`/`quote` for simple derives and SoA layouts.
- **Lean cold builds & fast dev linking:** Keep dependency graphs small, disable unused default features, use `ld64.lld`/`mold` + `sccache`, and prefer dynamic linking (`-C prefer-dynamic` / `dylib` dev deps or `fastbuild` shared libs) in dev so relinking stays sub-second.
- **Hardware floor:** Use `memchr` for byte scans, private-column `with_capacity` SoA (`macro_rules!` or `soa_derive`), and `deranged` / `NonZero*` newtypes for refinements.
- **Deterministic tests:** Use `proptest` (commit `proptest-regressions/`), `stateright`, and `turmoil`/`loom` instead of sleeps.

## Refactoring Existing Workspaces
1. Run `carnage init -w <ws>` and `carnage daemon -w <ws> &`.
2. Extract bodies of frequently edited generic, `#[inline]`, `const`, or `async` functions into concrete `*_inner` helpers.
3. Isolate OS I/O behind traits and enforce with `clippy.toml` (`disallowed-types`).
4. Iterate with `carnage check` / `carnage test`; run `cargo test --workspace` before committing.

## Invariants
- Fast-path `carnage check` writes only to `~/.cache/carnage/<ws-hash>/scratch/` and never mutates `target/` or the workspace `.carnage/` directory.
- Signature, visibility, generic, `#[inline]`, `const`, `async`, RPIT, macro, `static`/`const`, and syntax edits fail closed to `cargo` (`docs/soundness.md`).
