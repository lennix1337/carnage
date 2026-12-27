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

## Cutting Each Slice Safely

When a concrete `fn` body changes without changing its signature (not generic, `#[inline]`, `const`, `async`, or `impl Trait`), each block in the red flame row can be cut safely:

- **Cargo (`~42 ms` + cascades):** Hash the crate interface separately from function bodies ([gate.rs](crates/brs/src/gate.rs)); when unchanged, skip Cargo and replay captured `rustc` flags directly ([check.rs](crates/brs/src/check.rs)).
- **`expand + resolve` (`~34 ms`):** Cache unchanged sibling files in RAM with concrete bodies stubbed as `{ loop {} }` ([stub.rs](crates/brs-driver/src/stub.rs)), keeping `const`, `async`, RPIT, and macros intact.
- **`.rmeta` (`~24 ms`):** Stop `rustc_driver` right after checking the edited function ([brs-driver](crates/brs-driver/src/main.rs)); no downstream metadata changed.
- **`lints` + coherence (`~14 ms`):** Run `tcx.typeck(def_id)` and `tcx.mir_borrowck(def_id)` on only the edited `LocalDefId`.
- **`incr` disk write (`~12 ms`):** Keep `rustc_driver` resident in RAM and exit before persisting the dep-graph.

Any edit outside a concrete function body falls back to full `cargo` ([docs/soundness.md](docs/soundness.md)).
