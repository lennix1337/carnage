# Claim 10: Exhaustive Model Checking and Shrinking Beat Sleep-Based Tests in Speed and Bug Discovery

- **Tier:** `proven` (Falsification & Model Checking)
- **Origin:** Blood `verify` + shrinking ([airlock.rs](../../examples/src/airlock.rs), [shrinking.rs](../../examples/src/shrinking.rs)) + zero `test_sleep`
- **Status:** Tracked programmatically in `claims_bench` (`10-model-check-and-shrink`)

## Hypothesis
Running an exhaustive BFS model check on a compact TCB state machine (`Airlock`) and a seeded property fuzzer + delta-debug shrinker (`Vault`) discovers and minimizes multi-step invariant violations in microseconds — thousands of times faster than even one 10 ms `std::thread::sleep` test.

## Before / After
```rust
// Before: wall-clock sleep + 1 happy-path assert misses 4-step interlock races
std::thread::sleep(Duration::from_millis(10));
assert!(airlock_step_happy_path());

// After: exhaustive BFS model check + deterministic shrinker in < 5 us
assert!(matches!(airlock::explore(Airlock { interlock: true }), Verdict::Safe));
assert_eq!(airlock::explore(Airlock { interlock: false }).counterexample_len(), Some(4));
assert_eq!(shrinking::find_and_shrink_counterexample(0xBEEF, 2000).unwrap().len(), 3);
```

## Proof Method
1. Runs `blood_examples::airlock::explore` on both safe (`interlock: true`) and buggy (`interlock: false`, verifies exact 4-step shortest counterexample) models.
2. Runs `blood_examples::shrinking::find_and_shrink_counterexample(0xBEEF, 2000)` and verifies exact 3-step minimal bug trace.
3. Benchmarks combined model-check + shrink latency against a single 10 ms sleep-based test (`> 1,000x` speedup).

## Falsification Condition (When This Stops Holding)
This claim fails if combined BFS + shrinking exceeds 1 ms on this finite TCB model, or if it fails to find the 4-step `Airlock` bug or 3-step `Vault` counterexample. Larger unbounded state spaces require Kani, Verus, or Shuttle instead of naive BFS.

## Reproduce
```bash
cargo run --release --bin claims_bench -- --filter 10-model-check-and-shrink
```
