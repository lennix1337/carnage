# Claim 07: Typed `Result` Prevents Lock-Poison Cascades and Cuts Error Cost

- **Tier:** `safe` (Crash & Lock-Poison Hygiene)
- **Origin:** SpacetimeDB worker panic & `Mutex` poisoning (`table.rs:1790`) + Blood `fails`
- **Status:** Tracked programmatically in `claims_bench` (`07-typed-result-vs-panic-poison`)

## Hypothesis
Calling `.unwrap()` while holding a `std::sync::Mutex` poisons the lock on a single bad input and cascades failures to every subsequent valid request. Returning a typed `Result<T, E>` keeps the lock unpoisoned (100% survival of subsequent requests) and handles errors orders of magnitude faster than `catch_unwind`.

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
1. Triggers 1 missing-key lookup on a shared `Mutex<BTreeMap>` under `catch_unwind` (before) vs `Result` (after), followed by 100 valid lookups.
2. Verifies the panic path poisons the lock (`0/100` subsequent `.lock().unwrap()` calls survive) while the typed path completes `100/100` valid lookups.
3. Benchmarks error-handling latency (`catch_unwind` panic vs typed `Result::Err`).

## Falsification Condition (When This Stops Holding)
This claim stops holding for poisoning only if the codebase replaces `std::sync::Mutex` with a non-poisoning mutex and guarantees atomic rollback on unwind, or if stack unwinding approaches nanosecond `Result` speed.

## Reproduce
```bash
cargo run --release --bin claims_bench -- --filter 07-typed-result-vs-panic-poison
```
