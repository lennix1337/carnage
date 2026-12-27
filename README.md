<h1 align="center">bloody-rust</h1>

<p align="center">
  Inspired by <a href="https://blood-lang.org/">Blood</a>, I wanted to understand how it was so fast, and what could be brought back to Rust proper without losing what makes Rust good. <strong>This project is that exploration.</strong>
</p>

---

## Why Blood Feels Instant (and Rust Does Not)

On a **warm rebuild** where you change one line inside a function body (`fn` body edit), its signature, callers, and downstream crates do not change. Blood's `query-v2` engine checks only that definition (**22.96 ms** private, **30.05 ms** `pub fn`), and its test runner executes only reachable tests (**202–222 ms**, `executed=8 cached=3`).

Spoiler: Rust does none of that.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/blood-vs-rust-dark.svg">
    <source media="(prefers-color-scheme: light)" srcset="docs/blood-vs-rust-light.svg">
    <img alt="1-line body change, from Blood's own examples: bloody-rust takes 15.4 ms, Blood 0.0.24 takes 28.5 ms, and Normal Rust cargo check takes 127.8 ms" src="docs/blood-vs-rust-light.svg" width="1060">
  </picture>
</p>

[Runnable examples](examples/)

*This is only one narrow slice (warm `fn` body edits). We will cover the rest of the build and edit spectrum later. See [Rust vs Blood: full use-case map](docs/rust-vs-blood.md).*

---

## Cutting Each Slice Safely (Unchanged Signatures)

When a `fn` body changes without changing its signature (and the function is not generic, `#[inline]`, `const`, `async`, or `impl Trait`), every colored block in the red flame row above can be cut without weakening Rust's type checker or borrow checker.

### 1. Cargo (`~42 ms` per crate, plus downstream cascades)
Cargo re-reads manifests, recomputes fingerprints, spawns `rustc`, and cascades rebuilds whenever `.rmeta` changes. **Safe cut:** hash the crate's interface surface separately from eligible function bodies ([gate.rs](crates/brs/src/gate.rs)); when `interface_hash` matches, skip Cargo and replay the captured `rustc` flags directly on the edited crate ([check.rs](crates/brs/src/check.rs)), falling back to full `cargo` on any interface or syntax change.

### 2. `expand + resolve` (`~34 ms` here, `164 ms` on 503-file `tokio`)
`rustc` re-parses, macro-expands, and resolves every `.rs` file in the crate on every run. **Safe cut:** serve unchanged sibling files from a RAM cache with concrete function bodies replaced by `{ loop {} }` ([stub.rs](crates/brs-driver/src/stub.rs)), preserving `const`, `async`, `impl Trait`, and macro definitions verbatim so every signature and type resolves identically.

### 3. `.rmeta` (`~24 ms` here, `82 ms` on `tokio`)
`rustc` re-encodes the crate's compiled metadata for downstream crates even though no public type, signature, or trait impl changed. **Safe cut:** run `rustc` in-process via `rustc_driver` and return `Compilation::Stop` right after checking the edited function ([brs-driver](crates/brs-driver/src/main.rs)), skipping `.rmeta` encoding completely.

### 4. `lints` and coherence (`~14 ms` here, `112 ms` on `tokio`)
`rustc` re-runs crate-wide privacy checks, lints, and global trait-impl coherence across untouched items. **Safe cut:** when the gate proves no `pub` item, signature, or nested `impl` changed, invoke `tcx.typeck(def_id)` and `tcx.mir_borrowck(def_id)` on only the edited `LocalDefId` and skip untouched items.

### 5. `incr` disk write (`~12 ms` here, `38 ms` on `tokio`)
`rustc` serializes its incremental dependency graph back to disk before exiting. **Safe cut:** keep the `rustc_driver` worker resident in RAM and stop before persistence, eliminating both disk serialization and repeated `librustc_driver` dynamic-linker startup.
