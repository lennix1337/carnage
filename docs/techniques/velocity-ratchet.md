# Velocity Ratchet & Monolith Splitting (`carnage ratchet`)

## The Words
- **Monolithic crate:** A single crate with dozens or hundreds of `.rs` files that forces serial parsing on every edit.
- **`.rmeta` leak:** Putting hot logic inside generic, `#[inline]`, `const`, `async`, or `impl Trait` functions so edits spill into downstream crates.
- **Ratchet:** A CI allowlist (`.carnage/ratchet.txt`, sorted 1 entry per line) that lets fixes delete lines without Git merge conflicts and blocks new hotspots.

## The Mental Model
Fast build tools cannot outrun a tangled crate graph forever. Measure the exact bottlenecks, fix the top ones, and lock the gains in CI.

## How `carnage` Does It
- `carnage analyze` ranks monolithic crates, `pub`-fanout (`pub_items * rdeps`), `.rmeta` leaks, sans-IO violations, and missing fast linkers ([`lld`](https://lld.llvm.org/)/[`mold`](https://github.com/rui314/mold), `-C prefer-dynamic`).
- `carnage init` scaffolds `.cargo/config.toml`, [`clippy.toml`](https://doc.rust-lang.org/clippy/configuration.html), and `CARNAGE.md`.
- `carnage ratchet` tightens `.carnage/ratchet.txt` automatically on improvement (or runs read-only with `--check`) and fails CI on any new hotspot.

### Literally How It Works (Code Example)

**Before (`.rmeta` leak — every edit rebuilds downstream crates):**
```rust
pub fn parse_input<R: AsRef<str>>(raw: R) -> Option<u64> {
    let s = raw.as_ref().trim();
    // 80 lines of hot logic inside a generic fn -> copied into .rmeta!
    s.parse().ok()
}
```

**After (thin generic wrapper + concrete `*_inner` helper -> 12–60 ms fast path):**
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
- Splitting `tokio::util::rand` out of `tokio`'s 503-file monolith: **188.1 ms -> 35.1 ms** (**5.4x faster**, **17.3x** vs `cargo`).
- `carnage analyze` on `starlift` (2.33M LOC) immediately ranked `starlift-win32-core` (`score = 38,892`) as a **7.5x** larger blast radius than #2.

## What's the Catch?
- `carnage ratchet` flags and locks regressions, but humans or agents still have to do the crate split or `*_inner` extraction.
- Splitting crates blindly without grouping by consumer cluster can create micro-crate sprawl; only split cohesive domains with low downstream overlap.
- Fast linkers (`lld`/`mold`) and Cranelift require local toolchain installation (`carnage init` scaffolds the config, not the system binaries).

## What Would Replace This Upstream
Fast dev defaults out of the box in `cargo` (`lld`/`mold`, Cranelift with LLVM fallback) plus built-in `clippy` / `cargo` lints for monolithic crates, `pub`-fanout, and `.rmeta` leaks. See [upstream-wishlist.md](../upstream-wishlist.md).

## Interactions With Other Techniques
- **[AST Isolation Gate](ast-isolation-gate.md) & [JIT Hot-Patching](jit-hot-patching.md):** Splitting monoliths and extracting `*_inner` helpers multiplies local fast-path hit rate and cuts the serial parse floor.
- **[`.rmeta` Early Cutoff](rmeta-early-cutoff.md) & [`pub` Symbol Pruning](pub-symbol-pruning.md):** Reducing `pub`-fanout and `.rmeta` leaks permanently shrinks CI and RBE blast radius.
