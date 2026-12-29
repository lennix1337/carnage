# Claim 12: Low-Cardinality Promise Labels Keep Metric Memory at O(1) vs High-Cardinality Growth

- **Tier:** `promises` (SRE Golden Signals & Cardinality Lock)
- **Origin:** [realm/plan.md](../../docs/techniques/velocity-ratchet.md) SRE rule ("Prometheus labels never hold names, tokens, or game IDs")
- **Status:** `claims_bench` verifies `12-promise-cardinality-oom`.

## Hypothesis
Attaching unbounded labels (`user_id`, `ip`, `session_id`) to a metric creates `O(N_requests)` time-series entries that exhaust RAM and slow lookups.
Restricting labels to small closed enums (`surface` and `result`) locks series count to `O(1)` (`<= 12` series).
Fixed array indexing also reduces metric recording latency.

## Before / After
```rust
// Before: unbounded label values -> 50,000 distinct metric series in RAM
metrics.entry(format!("login_fail{{user={user},ip={ip}}}")).and_modify(|c| *c += 1).or_insert(1);

// After: closed enum labels -> 6 fixed series, zero string allocation
metrics[surface as usize][result as usize] += 1;
```

## Proof Method
1. The benchmark simulates 50,000 login events across distinct users and IPs.
2. Each run records events in a high-cardinality string-labeled registry (`HashMap<String, u64>`) and in a fixed 2x3 `u64` enum-indexed array.
3. The test verifies total event sum parity (`50,000`).
4. The benchmark compares series count (`50,000` versus `6`) and ns/event latency between both registries.

## Falsification Condition
This claim fails only if total unique users and IPs remain below a small constant (`< 10`).
Public internet services do not meet that bound.

## Reproduce
```bash
cargo run --release --bin claims_bench -- --filter 12-promise-cardinality-oom
```
