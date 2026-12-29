# Claim 04: Computing Outside the Lock Eliminates Multi-Core Contention Stalls

- **Tier:** `fast` (Zero-Wait Execution)
- **Origin:** StarLift D3D12/host lock-wait fixes (`098f8f333`, `6bf117f2d`) and SpacetimeDB lock contention
- **Status:** `claims_bench` verifies `04-work-under-lock`.

## Hypothesis
Running CPU-bound preparation work (hashing, compiling, or transforming data) inside a shared `Mutex` serializes all worker threads.
Computing the result unlocked and acquiring the lock only for the final map insert restores parallel scaling.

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
1. The benchmark spawns 4 worker threads that execute identical compute-and-insert workloads under both patterns.
2. The test verifies that both runs produce identical final map contents.
3. The benchmark measures total wall time and the parallel speedup ratio.

## Falsification Condition
This claim fails on multi-core hosts (`>= 4` cores) if unlocked preparation is less than 2x faster than locked compute.
This claim does not apply to 1-core hosts because 1-core hosts lack parallel execution.

## Reproduce
```bash
cargo run --release --bin claims_bench -- --filter 04-work-under-lock
```
