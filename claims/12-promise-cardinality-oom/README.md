# Claim 12: Low-Cardinality Promise Labels Keep Metric Memory at O(1) vs High-Cardinality Explosion

- **Tier:** `promises` (SRE Golden Signals & Cardinality Lock)
- **Origin:** [realm/plan.md](../../docs/techniques/velocity-ratchet.md) SRE rule ("Prometheus labels never hold names, tokens, or game IDs")
- **Status:** Tracked programmatically in `claims_bench` (`12-promise-cardinality-oom`)

## Hypothesis
Attaching unbounded labels (`user_id`, `ip`, `session_id`) to a metric creates `O(N_requests)` time-series entries that explode RAM and slow lookups. Restricting labels to small closed enums (`surface × result`) locks series count to `O(1)` (`<= 12` series) and cuts metric recording latency.

## Before / After
```rust
// Before: unbounded label values -> 50,000 distinct metric series in RAM
metrics.entry(format!("login_fail{{user={user},ip={ip}}}")).and_modify(|c| *c += 1).or_insert(1);

// After: closed enum labels -> 6 fixed series, zero string allocation
metrics[surface as usize][result as usize] += 1;
```

## Proof Method
1. Simulates 50,000 login events across distinct users and IPs.
2. Records both a high-cardinality string-labeled registry (`HashMap<String, u64>`) and a fixed low-cardinality enum-indexed table (`[[u64; 3]; 2]`).
3. Verifies total event sum parity (`50,000`) and compares series count (`50,000` vs `6`) and ns/event latency.

## Falsification Condition (When This Stops Holding)
This claim fails only if total unique users/IPs are bounded to a tiny constant (`< 10`), which never holds on public internet services.

## Reproduce
```bash
cargo run --release --bin claims_bench -- --filter 12-promise-cardinality-oom
```
