# Claim 01: Concrete `*_inner` Bodies Isolate `.rmeta` and Reduce Warm Check Time

- **Tier:** `fast` (Build Velocity)
- **Origin:** Blood definition-level isolation and the `carnage` AST Isolation Gate
- **Status:** `claims_bench` verifies `01-rmeta-concrete-inner`.

## Hypothesis
Generic and `#[inline]` function bodies enter crate `.rmeta` files and force downstream crate rebuilds on body edits.
Extracting the logic into a concrete `*_inner` helper keeps body edits on the isolated `BodyOnly` path instead of the `Full` path.

## Before / After
```rust
// Before: generic body leaks into `.rmeta` -> downstream crates rebuild
pub fn compute<T: Into<i64>>(x: T) -> i64 {
    let v = x.into();
    let a = v * 3;
    let b = a + 7;
    b ^ 0x55
}

// After: thin generic wrapper + concrete `*_inner` helper -> isolated check
pub fn compute<T: Into<i64>>(x: T) -> i64 { compute_inner(x.into()) }
fn compute_inner(v: i64) -> i64 {
    let a = v * 3;
    let b = a + 7;
    b ^ 0x55
}
```

## Proof Method
1. The benchmark classifies a 1-line body edit in both versions with `carnage::gate::classify_change`.
2. The test verifies that the generic edit returns `FallbackFull` and that the `*_inner` edit returns `BodyOnly`.
3. The benchmark measures check latency on `fixtures/bench-ws` for a full `cargo check` cascade and an isolated single-crate `rustc --emit=metadata` check.

## Falsification Condition
This claim becomes obsolete if upstream `rustc` ships interface-only `.rmeta` hashing and skips downstream rebuilds for generic body edits.
This claim also becomes obsolete if a full `cargo check` takes less than 1.2x the time of an isolated single-crate check.

## Reproduce
```bash
cargo run --release --bin claims_bench -- --filter 01-rmeta-concrete-inner
```
