<h1 align="center">bloody-rust</h1>

<p align="center">
  Inspired by <a href="https://blood-lang.org/">Blood</a>, I wanted to understand how it was so fast, and what could be brought back to Rust proper without losing what makes Rust good. <strong>This project is that exploration.</strong>
</p>

---

## Why Blood Feels Instant (and Rust Does Not)

On a **warm rebuild** where you change one line inside a private function, its signature, callers, and downstream crates do not change. Blood's `query-v2` engine checks only that definition (**22.96 ms**), and its test runner executes only reachable tests (**202.09 ms**, `executed=8 cached=3`). Even editing a `pub fn` body with an unchanged signature stays fast in Blood (**30.05 ms** check, **221.97 ms** test).

Spoiler: Rust does none of that.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/blood-vs-rust-dark.svg">
    <source media="(prefers-color-scheme: light)" srcset="docs/blood-vs-rust-light.svg">
    <img alt="1-line body change, from Blood's own examples: bloody-rust takes 15.4 ms, Blood 0.0.24 takes 28.5 ms, and Normal Rust cargo check takes 127.8 ms" src="docs/blood-vs-rust-light.svg" width="1060">
  </picture>
</p>

[Runnable examples](examples/)
