# Claim 10: Exhaustive Model Checking and Shrinking Beat Sleep-Based Tests in Speed and Bug Discovery

- **Tier:** `proven` (Falsification & Model Checking)
- **Origin:** Blood `verify`, shrinking ([airlock.rs](../../examples/src/airlock.rs), [shrinking.rs](../../examples/src/shrinking.rs)), and zero `test_sleep`
- **Status:** `claims_bench` verifies `10-model-check-and-shrink`.

## Hypothesis
An exhaustive BFS model check on a compact TCB state machine (`Airlock`) discovers multi-step invariant violations in microseconds.
A seeded property fuzzer and delta-debug shrinker (`Vault`) minimizes those failures to short traces.
Both techniques run thousands of times faster than a single 10 ms `std::thread::sleep` test.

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
1. The test runs `blood_examples::airlock::explore` on the safe model (`interlock: true`) and the buggy model (`interlock: false`).
2. For the buggy `Airlock` model, the test verifies the exact 4-step shortest counterexample.
3. The test runs `blood_examples::shrinking::find_and_shrink_counterexample(0xBEEF, 2000)` and verifies the exact 3-step minimal bug trace.
4. The benchmark compares combined model-check and shrink latency against a single 10 ms sleep-based test (`> 1,000x` speedup).

## Falsification Condition
This claim fails if combined BFS and shrinking latency exceeds 1 ms on this finite TCB model.
This claim also fails if the suite misses the 4-step `Airlock` bug or the 3-step `Vault` counterexample.
Larger unbounded state spaces require Kani, Verus, or Shuttle instead of plain BFS.

## Reproduce
```bash
cargo run --release --bin claims_bench -- --filter 10-model-check-and-shrink
```
