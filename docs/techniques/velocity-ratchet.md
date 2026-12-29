# Velocity Ratchet & Monolith Splitting (`carnage ratchet`)

`carnage ratchet` measures workspace build bottlenecks and blocks new architectural regressions in CI.

## Terms

- **Monolithic crate:** A single crate with dozens or hundreds of `.rs` files that forces serial parsing on every edit.
- **`.rmeta` leak:** Placing hot logic inside generic, `#[inline]`, `const`, `async`, or `impl Trait` functions so edits propagate to downstream crates.
- **Ratchet:** A sorted CI allowlist (`.carnage/ratchet.txt`, 1 entry per line). Fixes delete entries without Git merge conflicts, and CI rejects new hotspots.

## Core Rule

Fast build tools cannot offset a tangled crate graph forever. Measure the top bottlenecks, fix them, and lock every gain in CI.

## How `carnage` Measures and Locks Improvements

Three commands analyze bottlenecks, configure the workspace, and enforce the allowlist.

- `carnage analyze` ranks monolithic crates, `pub`-fanout (`pub_items * rdeps`), `.rmeta` leaks, sans-IO violations, and missing fast linkers ([`lld`](https://lld.llvm.org/), [`mold`](https://github.com/rui314/mold), `-C prefer-dynamic`).
- `carnage init` creates `.cargo/config.toml`, [`clippy.toml`](https://doc.rust-lang.org/clippy/configuration.html), and `CARNAGE.md`.
- `carnage ratchet` tightens `.carnage/ratchet.txt` automatically after each improvement. With `--check`, it runs read-only and fails CI on any new hotspot.

### Code Example

**Before (`.rmeta` leak: every edit rebuilds downstream crates):**
```rust
pub fn parse_input<R: AsRef<str>>(raw: R) -> Option<u64> {
    let s = raw.as_ref().trim();
    // 80 lines of hot logic inside a generic fn -> copied into .rmeta!
    s.parse().ok()
}
```

**After (thin generic wrapper and concrete `*_inner` helper: 12–60 ms fast path):**
```rust
pub fn parse_input<R: AsRef<str>>(raw: R) -> Option<u64> {
    parse_input_inner(raw.as_ref())
}

fn parse_input_inner(s: &str) -> Option<u64> {
    // 80 lines of hot logic here -> isolated from downstream crates!
    s.trim().parse().ok()
}
```

**Locked in CI (`.carnage/ratchet.txt`):**
```text
# carnage ratchet allowlist (sorted, 1 entry per line, zero line numbers)
sans_io crates/core/src/io.rs::std::fs
velocity crates/core/src/parse.rs::parse_input
```

## Measured Impact

- Extracting `tokio::util::rand` from the 503-file `tokio` monolith: **188.1 ms -> 35.1 ms** (**5.4x faster**, **17.3x** vs `cargo`).
- `carnage analyze` on `starlift` (2.33M LOC) ranked `starlift-win32-core` (`score = 38,892`) with a **7.5x** larger blast radius than #2.

## Constraints and Trade-offs

Three limits bound `carnage ratchet`.

- `carnage ratchet` reports and blocks regressions. Engineers or agents still perform each crate split or `*_inner` extraction.
- Splitting crates without grouping by consumer cluster creates micro-crate sprawl. Split only cohesive domains with low downstream overlap.
- Fast linkers (`lld`, `mold`) and Cranelift require local toolchain installation. `carnage init` writes the config files, not the system binaries.

## Upstream Replacement

Fast default dev settings in `cargo` (`lld` or `mold`, plus Cranelift with LLVM for unsupported crates) would remove manual config scaffolding. Built-in `clippy` and `cargo` lints for monolithic crates, `pub`-fanout, and `.rmeta` leaks would replace the ratchet checks. See [upstream-wishlist.md](../upstream-wishlist.md).

## Interactions With Other Techniques

- **[AST Isolation Gate](ast-isolation-gate.md) and [JIT Hot-Patching](jit-hot-patching.md):** Splitting monolithic crates lowers the serial parse floor. Extracting `*_inner` helpers raises the local fast-path hit rate.
- **[`.rmeta` Early Cutoff](rmeta-early-cutoff.md) and [`pub` Symbol Pruning](pub-symbol-pruning.md):** Reducing `pub`-fanout and `.rmeta` leaks permanently shrinks the CI and RBE rebuild blast radius.
