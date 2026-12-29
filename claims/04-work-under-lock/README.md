# Claim 04: Computing Outside the Lock Eliminates Multi-Core Contention Stalls

- **Tier:** `fast` (Zero-Wait Execution)
- **Origin:** StarLift D3D12/host lock-wait fixes (`098f8f333`, `6bf117f2d`) + SpacetimeDB lock contention
- **Status:** Tracked programmatically in `claims_bench` (`04-work-under-lock`)

## Hypothesis
Running CPU-bound preparation work (hashing, compiling, or transforming data) while holding a shared `Mutex` serializes all worker threads. Computing unlocked and acquiring the lock only for the final map insert restores parallel scaling.

## Before / After
```rust
// Before: holds shared lock while doing heavy work -> serializes all cores
let mut map = shared.lock().unwrap();
let digest = heavy_hash(key);
map.insert(key, digest);

// After: computes in parallel, holds lock only for O(1) insert
let digest = heavy_hash(key);
shared.lock().unwrap().insert(key, digest);
```

## Proof Method
1. Spawns 4 worker threads executing identical compute-and-insert workloads under both patterns.
2. Verifies both runs produce the exact same final map contents.
3. Measures total wall time and parallel speedup ratio.

## Falsification Condition (When This Stops Holding)
This claim fails on multi-core hosts (`>= 4` cores) if unlocked preparation is less than 2x faster than holding the lock during compute, or on 1-core hosts where no parallel execution exists.

## Reproduce
```bash
cargo run --release --bin claims_bench -- --filter 04-work-under-lock
```
