# Claim 07: Typed `Result` Prevents Lock-Poison Cascades and Reduces Error Cost

- **Tier:** `safe` (Crash & Lock-Poison Hygiene)
- **Origin:** SpacetimeDB worker panic and `Mutex` poisoning (`table.rs:1790`) plus Blood `fails`
- **Status:** `claims_bench` verifies `07-typed-result-vs-panic-poison`.

## Hypothesis
Calling `.unwrap()` while holding a `std::sync::Mutex` poisons the lock on one bad input and breaks every later valid request.
Returning a typed `Result<T, E>` keeps the lock unpoisoned so 100% of later valid requests succeed.
A typed `Result<T, E>` also returns errors in nanoseconds instead of unwinding the stack through `catch_unwind`.

## Before / After
```rust
// Before: one missing key panics under Mutex -> poisons lock for all callers
pub fn lookup_panic(t: &Mutex<BTreeMap<u32, u64>>, k: u32) -> u64 {
    let guard = t.lock().unwrap();
    *guard.get(&k).unwrap()
}

// After: typed Result -> zero poisoning, nanosecond error return
pub fn lookup_typed(t: &Mutex<BTreeMap<u32, u64>>, k: u32) -> Result<u64, LookupErr> {
    let guard = t.lock().map_err(|_| LookupErr::Poisoned)?;
    guard.get(&k).copied().ok_or(LookupErr::Missing(k))
}
```

## Proof Method
1. The benchmark triggers 1 missing-key lookup on a shared `Mutex<BTreeMap>` using `catch_unwind` (before) or `Result` (after).
2. The benchmark then runs 100 valid lookups against the same mutex.
3. The test verifies that the panic path poisons the lock (`0/100` later `.lock().unwrap()` calls survive).
4. The test verifies that the typed path completes `100/100` valid lookups.
5. The benchmark measures error-handling latency for `catch_unwind` panics against typed `Result::Err` returns.

## Falsification Condition
The poisoning claim fails only if the codebase replaces `std::sync::Mutex` with a non-poisoning mutex and guarantees atomic rollback on unwind.
The latency claim fails only if stack unwinding matches nanosecond `Result` speed.

## Reproduce
```bash
cargo run --release --bin claims_bench -- --filter 07-typed-result-vs-panic-poison
```
