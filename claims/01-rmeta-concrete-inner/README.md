# Claim 01: Concrete `*_inner` Bodies Isolate `.rmeta` and Cut Warm Check Time

- **Tier:** `fast` (Build Velocity)
- **Origin:** Blood definition-level isolation + `carnage` AST Isolation Gate
- **Status:** Tracked programmatically in `claims_bench` (`01-rmeta-concrete-inner`)

## Hypothesis
Moving function logic out of a generic or `#[inline]` function into a concrete `*_inner` helper keeps body edits on the isolated fast path (`BodyOnly`) instead of failing closed (`Full`) and rebuilding downstream crates.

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
1. Classifies a 1-line body edit in both versions with `carnage::gate::classify_change`.
2. Verifies the generic edit fails closed (`FallbackFull`) while the `*_inner` edit stays isolated (`BodyOnly`).
3. Measures real check latency on `fixtures/bench-ws`: full `cargo check` cascade vs isolated single-crate `rustc --emit=metadata`.

## Falsification Condition (When This Stops Holding)
This claim becomes obsolete if upstream `rustc` ships interface-only `.rmeta` hashing and skips downstream rebuilds for generic body edits, or if full `cargo check` drops below 1.2x of isolated single-crate checks.

## Reproduce
```bash
cargo run --release --bin claims_bench -- --filter 01-rmeta-concrete-inner
```
